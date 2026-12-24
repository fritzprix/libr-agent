//! Image-local to absolute virtual-desktop coordinate mapping and monitor bounds validation.
//!
//! Pure parsing/mapping helpers are always compiled; the `xcap` monitor
//! enumeration (bounds checks, `display_index` resolution) exists only in GUI
//! builds. The container virtual-display path (#3771) uses the pure helpers
//! plus its own fixed virtual-display bounds.

use serde_json::Value;

#[cfg(feature = "gui")]
use xcap::Monitor;

/// Mapping used when converting image-local screenshot coordinates to absolute
/// virtual-desktop coordinates for OS input.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageCoordMapping {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width_scale: f64,
    pub height_scale: f64,
}

/// Default image→absolute scale when capture metadata omits `width_scale` /
/// `height_scale`.
///
/// Must stay `1.0`: on DPI-aware hosts (e.g. Tauri) screenshot pixels and Enigo
/// absolute moves are both physical. Never default to `1/scale_factor` — that
/// double-applies DPI (e.g. image `(352, 1772)` → absolute `(176, 886)` at 200%).
pub const DEFAULT_IMAGE_TO_ABSOLUTE_SCALE: f64 = 1.0;

/// Resolve image→absolute scales from optional capture structured-content values.
#[inline]
pub fn resolve_image_to_absolute_scales(
    width_scale: Option<f64>,
    height_scale: Option<f64>,
) -> (f64, f64) {
    (
        width_scale.unwrap_or(DEFAULT_IMAGE_TO_ABSOLUTE_SCALE),
        height_scale.unwrap_or(DEFAULT_IMAGE_TO_ABSOLUTE_SCALE),
    )
}

impl ImageCoordMapping {
    pub fn to_absolute(self, image_x: i32, image_y: i32) -> (i32, i32) {
        let abs_x = self.origin_x + (image_x as f64 * self.width_scale).round() as i32;
        let abs_y = self.origin_y + (image_y as f64 * self.height_scale).round() as i32;
        (abs_x, abs_y)
    }
}

fn optional_i32_coord(args: &Value, name: &str) -> Result<Option<i32>, String> {
    match args.get(name) {
        None => Ok(None),
        Some(v) => {
            let Some(i) = v.as_i64() else {
                return Err(format!("Parameter '{name}' must be an integer."));
            };
            if i < i64::from(i32::MIN) || i > i64::from(i32::MAX) {
                return Err(format!(
                    "Parameter '{name}' must be a valid 32-bit integer coordinate."
                ));
            }
            Ok(Some(i as i32))
        }
    }
}

fn optional_positive_f64(args: &Value, name: &str) -> Result<Option<f64>, String> {
    match args.get(name) {
        None => Ok(None),
        Some(v) => {
            let Some(n) = v.as_f64() else {
                return Err(format!("Parameter '{name}' must be a number."));
            };
            if !(n.is_finite() && n > 0.0) {
                return Err(format!(
                    "Parameter '{name}' must be a finite number greater than 0."
                ));
            }
            Ok(Some(n))
        }
    }
}

/// Parsed and validated coordinate-mapping arguments (`display_index`,
/// explicit origin, and image→absolute scales).
pub(super) struct ParsedCoordArgs {
    pub display_index: Option<usize>,
    pub origin: Option<(i32, i32)>,
    pub width_scale: f64,
    pub height_scale: f64,
}

/// Parse and validate `display_index` / `origin_x/y` / `width_scale` /
/// `height_scale` args. Shared by the host path (monitor resolution via xcap)
/// and the container path (single virtual display, #3771), so both report
/// identical errors for identical bad input.
pub(super) fn parse_coord_args(args: &Value) -> Result<ParsedCoordArgs, String> {
    let display_index = match args.get("display_index") {
        None => None,
        Some(v) => {
            let Some(i) = v.as_i64() else {
                return Err("Parameter 'display_index' must be an integer.".to_string());
            };
            if i < 0 {
                return Err(format!(
                    "Parameter 'display_index' must be a non-negative integer, got {i}."
                ));
            }
            Some(i as usize)
        }
    };

    let origin_x = optional_i32_coord(args, "origin_x")?;
    let origin_y = optional_i32_coord(args, "origin_y")?;
    let width_scale = optional_positive_f64(args, "width_scale")?;
    let height_scale = optional_positive_f64(args, "height_scale")?;

    let has_origin = origin_x.is_some() || origin_y.is_some();
    if has_origin && (origin_x.is_none() || origin_y.is_none()) {
        return Err(
            "Both 'origin_x' and 'origin_y' must be provided together (copy from media__captureScreen)."
                .to_string(),
        );
    }
    if (width_scale.is_some() || height_scale.is_some())
        && (width_scale.is_none() || height_scale.is_none())
    {
        return Err(
            "Both 'width_scale' and 'height_scale' must be provided together (copy from media__captureScreen)."
                .to_string(),
        );
    }

    let origin = match (origin_x, origin_y) {
        (Some(ox), Some(oy)) => Some((ox, oy)),
        _ => None,
    };
    let (width_scale, height_scale) = resolve_image_to_absolute_scales(width_scale, height_scale);

    Ok(ParsedCoordArgs {
        display_index,
        origin,
        width_scale,
        height_scale,
    })
}

/// Build an image→absolute mapping from `display_index` and/or explicit origin/scale
/// fields copied from `media__captureScreen` structured content.
pub fn resolve_image_coord_mapping(args: &Value) -> Result<Option<ImageCoordMapping>, String> {
    let parsed = parse_coord_args(args)?;

    if parsed.display_index.is_none() && parsed.origin.is_none() {
        // Absolute virtual-desktop coordinates (legacy / advanced mode).
        return Ok(None);
    }

    if let Some((ox, oy)) = parsed.origin {
        return Ok(Some(ImageCoordMapping {
            origin_x: ox,
            origin_y: oy,
            width_scale: parsed.width_scale,
            height_scale: parsed.height_scale,
        }));
    }

    let idx = parsed.display_index.expect("checked above");
    #[cfg(feature = "gui")]
    {
        monitor_mapping(idx, parsed.width_scale, parsed.height_scale)
    }
    #[cfg(not(feature = "gui"))]
    {
        let _ = (idx, parsed.width_scale, parsed.height_scale);
        Err(
            "Resolving 'display_index' to a monitor requires the GUI build (xcap monitor enumeration). In a Docker session with a virtual display, use display_index 0 or omit it."
                .to_string(),
        )
    }
}

/// Resolve `display_index` against the physical monitors via xcap (GUI builds).
#[cfg(feature = "gui")]
fn monitor_mapping(
    idx: usize,
    width_scale: f64,
    height_scale: f64,
) -> Result<Option<ImageCoordMapping>, String> {
    let monitors = Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    if monitors.is_empty() {
        return Err("No active display monitors found on the system.".to_string());
    }
    let monitor = monitors.get(idx).ok_or_else(|| {
        format!(
            "Display index {idx} is out of range. Available displays: 0 to {}.",
            monitors.len().saturating_sub(1)
        )
    })?;

    let mon_x = monitor
        .x()
        .map_err(|e| format!("Failed to read monitor X origin: {e}"))?;
    let mon_y = monitor
        .y()
        .map_err(|e| format!("Failed to read monitor Y origin: {e}"))?;

    // Origin comes from the monitor; scales come from
    // `resolve_image_to_absolute_scales` (identity by default — see
    // `DEFAULT_IMAGE_TO_ABSOLUTE_SCALE`). Pass measured width_scale/height_scale
    // from media__captureScreen structured content when present.
    Ok(Some(ImageCoordMapping {
        origin_x: mon_x,
        origin_y: mon_y,
        width_scale,
        height_scale,
    }))
}

pub(super) fn map_optional_point(
    x: Option<i32>,
    y: Option<i32>,
    mapping: Option<ImageCoordMapping>,
) -> Result<(Option<i32>, Option<i32>), String> {
    match (x, y, mapping) {
        (None, None, _) => Ok((None, None)),
        (Some(_), None, _) | (None, Some(_), _) => Err(
            "Coordinates must provide both 'x' and 'y' or neither (to use current cursor position)."
                .to_string(),
        ),
        (Some(px), Some(py), None) => Ok((Some(px), Some(py))),
        (Some(px), Some(py), Some(m)) => {
            let (ax, ay) = m.to_absolute(px, py);
            Ok((Some(ax), Some(ay)))
        }
    }
}

/// Validate coordinates against physical monitor bounds if displays are accessible.
#[cfg(feature = "gui")]
pub(super) fn validate_coordinates(x: i32, y: i32) -> Result<(), String> {
    // Check against detected monitors
    match Monitor::all() {
        Ok(monitors) if !monitors.is_empty() => {
            let mut display_infos = Vec::new();
            let mut within_any = false;

            for (idx, mon) in monitors.iter().enumerate() {
                let mon_x = match mon.x() {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let mon_y = match mon.y() {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                let mon_w = match mon.width() {
                    Ok(v) => v as i32,
                    Err(_) => continue,
                };
                let mon_h = match mon.height() {
                    Ok(v) => v as i32,
                    Err(_) => continue,
                };

                display_infos.push(format!(
                    "Display {idx}: x=[{mon_x}..{}], y=[{mon_y}..{}]",
                    mon_x + mon_w,
                    mon_y + mon_h
                ));

                if x >= mon_x && x < mon_x + mon_w && y >= mon_y && y < mon_y + mon_h {
                    within_any = true;
                    break;
                }
            }

            if !within_any {
                return Err(format!(
                    "Coordinates (x: {x}, y: {y}) are outside all detected screen boundaries. Available monitors: {}. Prefer media__captureScreen then desktop__computerControl with display_index + image-pixel x/y.",
                    display_infos.join("; ")
                ));
            }
        }
        Ok(_) | Err(_) => {
            // Fall back gracefully if display interrogation is restricted or headless
            log::debug!(
                "Could not enumerate monitors via xcap; skipping monitor bounds check for ({x}, {y})"
            );
        }
    }

    Ok(())
}
