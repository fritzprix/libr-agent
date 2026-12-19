//! Viewport geometry and window z-order safety for the debug E2E UI control
//! plane (#2902): coordinate mapping for the frontend bridge, window
//! read-back validation, and occlusion checks before OS input delivery.

use serde::{Deserialize, Serialize};
use warp::http::StatusCode;

pub use crate::mcp::builtin::desktop::handlers::clamp_to_window_bounds as clamp_to_viewport;

/// A rectangle in webview-viewport coordinates (what `getBoundingClientRect`
/// reports), as answered by the frontend bridge.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Center of `rect` in absolute screen coordinates, given the webview's
/// absolute inner origin.
pub fn element_center(origin: (i32, i32), rect: &ViewportRect) -> (i32, i32) {
    (
        origin.0 + rect.x + rect.width as i32 / 2,
        origin.1 + rect.y + rect.height as i32 / 2,
    )
}

/// Validated window inner origin `(x, y)`, inner size `(width, height)`, and
/// DPI scale factor.
pub type ViewportGeometry = ((i32, i32), (u32, u32), f64);

/// Validate the window's inner origin, inner size, and scale factor before
/// delivering any input (#2902). Never falls back to `(0, 0)` on a failed
/// read-back, which could send input outside the instance window.
pub fn window_viewport_geometry<E: std::fmt::Display>(
    position: Result<(i32, i32), E>,
    size: Result<(u32, u32), E>,
    scale: Result<f64, E>,
) -> Result<ViewportGeometry, String> {
    let origin = position.map_err(|error| format!("inner_position failed: {error}"))?;
    let (width, height) = size.map_err(|error| format!("inner_size failed: {error}"))?;
    if width == 0 || height == 0 {
        return Err(format!(
            "inner_size failed: zero viewport size {width}x{height}"
        ));
    }
    let scale = scale.map_err(|error| format!("scale_factor failed: {error}"))?;
    if !(scale.is_finite() && scale > 0.0) {
        return Err(format!("scale_factor failed: invalid scale {scale}"));
    }
    Ok((origin, (width, height), scale))
}

/// One window in front-to-back z-order (as returned by `xcap::Window::all()`)
/// for occlusion checks before OS input delivery (#2902 G1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZOrderedWindowFact {
    pub id: u32,
    pub pid: u32,
    pub minimized: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl ZOrderedWindowFact {
    pub fn contains_point(&self, (px, py): (i32, i32)) -> bool {
        if self.minimized || self.width == 0 || self.height == 0 {
            return false;
        }
        let max_x = self.x.saturating_add(self.width as i32);
        let max_y = self.y.saturating_add(self.height as i32);
        px >= self.x && px < max_x && py >= self.y && py < max_y
    }
}

/// Verify that OS input will land in `own_pid`'s window and nowhere else
/// (#2902 G1.1):
///
/// 1. The instance's Tauri window must be focused (`focused == true`). If
///    focus-stealing prevention or the compositor left another window focused,
///    refuse with `409 Conflict` instead of sending keystrokes or clicks to
///    the user's active window.
/// 2. When a target screen coordinate `target_point` is given, inspect the
///    z-ordered windows front-to-back (`xcap::Window::all()`). The first
///    non-minimized window covering `target_point` must belong to `own_pid`;
///    if a foreign PID's window sits above `target_point` (or no visible
///    window of `own_pid` covers it), refuse with `409 Conflict`.
pub fn verify_window_input_safety(
    focused: bool,
    z_ordered_windows: &[ZOrderedWindowFact],
    own_pid: u32,
    target_point: Option<(i32, i32)>,
) -> Result<(), (StatusCode, String)> {
    if !focused {
        return Err((
            StatusCode::CONFLICT,
            format!(
                "window owned by pid {own_pid} is not focused; refusing to deliver OS input while another window holds focus"
            ),
        ));
    }
    if let Some(point) = target_point {
        let topmost = z_ordered_windows
            .iter()
            .find(|window| window.contains_point(point));
        match topmost {
            Some(window) if window.pid == own_pid => Ok(()),
            Some(window) => Err((
                StatusCode::CONFLICT,
                format!(
                    "target point ({}, {}) is occluded by topmost window {} owned by foreign pid {} (expected own pid {own_pid})",
                    point.0, point.1, window.id, window.pid
                ),
            )),
            None => Err((
                StatusCode::CONFLICT,
                format!(
                    "no visible window owned by pid {own_pid} covers target point ({}, {})",
                    point.0, point.1
                ),
            )),
        }
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_window_input_safety_checks_focus_and_z_order_occlusion() {
        let own_window = ZOrderedWindowFact {
            id: 10,
            pid: 42,
            minimized: false,
            x: 100,
            y: 100,
            width: 800,
            height: 600,
        };
        let foreign_overlay = ZOrderedWindowFact {
            id: 99,
            pid: 999,
            minimized: false,
            x: 200,
            y: 150,
            width: 400,
            height: 300,
        };
        let minimized_foreign = ZOrderedWindowFact {
            minimized: true,
            ..foreign_overlay
        };

        // 1. Own window focused and topmost at target point -> allowed.
        assert!(verify_window_input_safety(
            true,
            &[minimized_foreign, own_window, foreign_overlay],
            42,
            Some((300, 250)),
        )
        .is_ok());

        // 2. Foreign non-minimized window above the target point -> refused (409).
        let err =
            verify_window_input_safety(true, &[foreign_overlay, own_window], 42, Some((300, 250)))
                .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert!(err.1.contains("occluded by topmost window 99"));
        assert!(err.1.contains("foreign pid 999"));

        // 3. Point outside the foreign overlay but still inside own window -> allowed.
        assert!(verify_window_input_safety(
            true,
            &[foreign_overlay, own_window],
            42,
            Some((150, 150)),
        )
        .is_ok());

        // 4. Unfocused window -> refused for type/key (no target point) and for pointer actions.
        let unfocused_key = verify_window_input_safety(false, &[own_window], 42, None).unwrap_err();
        assert_eq!(unfocused_key.0, StatusCode::CONFLICT);
        assert!(unfocused_key.1.contains("not focused"));

        let unfocused_click =
            verify_window_input_safety(false, &[own_window], 42, Some((300, 250))).unwrap_err();
        assert_eq!(unfocused_click.0, StatusCode::CONFLICT);
    }

    #[test]
    fn element_center_maps_viewport_rect_to_screen() {
        let rect = ViewportRect {
            x: 100,
            y: 50,
            width: 100,
            height: 40,
        };
        assert_eq!(element_center((200, 100), &rect), (350, 170));
    }

    #[test]
    fn clamp_to_viewport_keeps_input_inside_the_window() {
        let origin = (200, 100);
        let size = (800, 600);
        assert_eq!(clamp_to_viewport(origin, size, (500, 300)), (500, 300));
        assert_eq!(clamp_to_viewport(origin, size, (-5, -5)), (200, 100));
        assert_eq!(
            clamp_to_viewport(origin, size, (9999, 9999)),
            (200 + 799, 100 + 599)
        );
    }

    #[test]
    fn window_viewport_geometry_names_failing_read_backs() {
        assert_eq!(
            window_viewport_geometry::<&str>(Ok((10, 20)), Ok((800, 600)), Ok(1.5)).unwrap(),
            ((10, 20), (800, 600), 1.5)
        );
        assert!(
            window_viewport_geometry(Err("pos err"), Ok((800, 600)), Ok(1.0))
                .unwrap_err()
                .contains("inner_position failed")
        );
        assert!(
            window_viewport_geometry(Ok((0, 0)), Err("size err"), Ok(1.0))
                .unwrap_err()
                .contains("inner_size failed")
        );
        assert!(
            window_viewport_geometry::<&str>(Ok((0, 0)), Ok((0, 600)), Ok(1.0))
                .unwrap_err()
                .contains("zero viewport size")
        );
        assert!(
            window_viewport_geometry::<&str>(Ok((0, 0)), Ok((800, 600)), Ok(0.0))
                .unwrap_err()
                .contains("scale_factor failed")
        );
    }
}
