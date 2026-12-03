//! Window visibility / resize protocol for `POST /api/e2e-control/window`
//! (#2903 AC2, #3158, #3160, #3163).
//!
//! The resize protocol never trusts `set_size`: it subscribes to the window
//! system's `Resized` signal before applying, waits bounded for the
//! confirmation, repairs a swallowed request once (Linux/GTK), and always
//! replies with the size read back from the window system.

use std::convert::Infallible;
use std::sync::mpsc;

use serde::Deserialize;
use warp::http::StatusCode;

use super::handlers::{json_error, json_ok, JsonReply};

/// Body for `POST /api/e2e-control/window` (#2903 AC2): show/hide and resize
/// of the isolated instance's main window. At least one field is required;
/// `width` / `height` are logical pixels (window size) and must be given
/// together.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowBody {
    pub visible: Option<bool>,
    pub width: Option<f64>,
    pub height: Option<f64>,
}

/// Upper bound for a requested window size in logical pixels. Larger values
/// are harness bugs; answering 400 beats an opaque OS-level failure.
const MAX_WINDOW_SIZE: f64 = 16_384.0;

/// Validation decision for a window request, kept pure so the guard-chain
/// tests can pin it without a live window.
#[derive(Debug, PartialEq)]
pub enum WindowPlan {
    Apply {
        visible: Option<bool>,
        width: Option<f64>,
        height: Option<f64>,
    },
    Reject(&'static str),
}

pub fn plan_window(body: &WindowBody) -> WindowPlan {
    if body.visible.is_none() && body.width.is_none() && body.height.is_none() {
        return WindowPlan::Reject("Provide visible, width+height, or both");
    }
    if body.width.is_some() != body.height.is_some() {
        return WindowPlan::Reject("Provide width and height together");
    }
    for size in [body.width, body.height].into_iter().flatten() {
        if !(size.is_finite() && size > 0.0 && size <= MAX_WINDOW_SIZE) {
            return WindowPlan::Reject("width and height must be in (0, 16384]");
        }
    }
    WindowPlan::Apply {
        visible: body.visible,
        width: body.width,
        height: body.height,
    }
}

/// How long `POST /window` waits for the window system to confirm it applied
/// a requested resize before it reads the size back anyway (#3158).
const RESIZE_SETTLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// The window operations the resize protocol needs, behind one seam so
/// integration tests drive the production sequence with a fake window that
/// applies sizes asynchronously — a real Tauri window cannot be constructed
/// outside a running app (#3160 G1.2).
pub trait ResizeWindow {
    /// Current inner (content) size in physical pixels. The no-op pre-check
    /// compares against this, never the outer size: outer includes window
    /// decorations, so a request can equal the outer size while the content
    /// still needs to change (#3160 G1.1).
    fn inner_size(&self) -> Result<(u32, u32), String>;
    fn scale_factor(&self) -> Result<f64, String>;
    /// Subscribe to the window system's next `Resized` signal. The token
    /// ends the subscription through [`Self::unwatch`].
    fn watch_resized(&self) -> Result<(u32, mpsc::Receiver<()>), String>;
    fn unwatch(&self, token: u32);
    /// Apply a size in logical pixels.
    fn set_size(&self, width: f64, height: f64) -> Result<(), String>;
    /// Repair a resize the window system swallowed (#3163). Called only
    /// after `set_size` landed nowhere: no `Resized` signal and the inner
    /// size is still exactly what it was before the request. The default
    /// does nothing; Linux overrides it to force the resize through GTK.
    fn repair_resize(&self, _width: f64, _height: f64) -> Result<(), String> {
        Ok(())
    }
    /// Current outer (with decorations) size in physical pixels.
    fn outer_size(&self) -> Result<(u32, u32), String>;
}

impl<R: tauri::Runtime> ResizeWindow for tauri::WebviewWindow<R> {
    fn inner_size(&self) -> Result<(u32, u32), String> {
        self.inner_size()
            .map(|size| (size.width, size.height))
            .map_err(|error| format!("inner_size failed: {error}"))
    }
    fn scale_factor(&self) -> Result<f64, String> {
        self.scale_factor()
            .map_err(|error| format!("scale_factor failed: {error}"))
    }
    fn watch_resized(&self) -> Result<(u32, mpsc::Receiver<()>), String> {
        use tauri::Listener;
        let (sender, receiver) = mpsc::channel();
        let id = self.listen("tauri://resize", move |_| {
            let _ = sender.send(());
        });
        Ok((id, receiver))
    }
    fn unwatch(&self, token: u32) {
        use tauri::Listener;
        self.unlisten(token);
    }
    fn set_size(&self, width: f64, height: f64) -> Result<(), String> {
        self.set_size(tauri::LogicalSize::new(width, height))
            .map_err(|error| format!("set_size failed: {error}"))
    }
    /// Linux (#3163): the plain `set_size` request is swallowed on
    /// X11/mutter — `gtk_window_resize` reaches the live window but no
    /// X ConfigureRequest leaves the client (#3163 evidence 3). The
    /// repair drives the toplevel and its `GdkWindow` directly, whose
    /// ConfigureRequest the window manager does honor (#3163 evidence
    /// 4). See `resize_repair_linux` below.
    #[cfg(target_os = "linux")]
    fn repair_resize(&self, width: f64, height: f64) -> Result<(), String> {
        let (width, height) = (clamp_logical(width), clamp_logical(height));
        with_linux_webview_blocking(self, "repair_resize", move |widget| {
            resize_repair_linux(widget, width, height)
        })
    }
    fn outer_size(&self) -> Result<(u32, u32), String> {
        self.outer_size()
            .map(|size| (size.width, size.height))
            .map_err(|error| format!("outer_size failed: {error}"))
    }
}

/// How long a resize repair waits for its `with_webview` call to run on
/// the UI thread (#3163). The UI loop is live whenever a window exists; a
/// timeout means the loop is wedged and the handler must answer with an
/// error instead of hanging.
#[cfg(target_os = "linux")]
const REPAIR_UI_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Run `f` with the window's live webview widget on the UI thread and
/// wait for it, bounded by [`REPAIR_UI_CALL_TIMEOUT`] (#3163 G2.1 — the
/// Linux repair's channel + `with_webview` + timed receive plumbing).
#[cfg(target_os = "linux")]
fn with_linux_webview_blocking<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    context: &str,
    f: impl FnOnce(&webkit2gtk::WebView) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let (sender, receiver) = mpsc::channel();
    window
        .with_webview(move |webview| {
            let _ = sender.send(f(&webview.inner()));
        })
        .map_err(|error| format!("{context} could not reach the UI thread: {error}"))?;
    receiver
        .recv_timeout(REPAIR_UI_CALL_TIMEOUT)
        .map_err(|error| format!("{context} UI-thread call failed: {error}"))?
}

/// Clamp a logical pixel size into the range GTK accepts for a
/// `resize` call (#3163).
#[cfg(target_os = "linux")]
fn clamp_logical(size: f64) -> i32 {
    size.round().clamp(1.0, i32::MAX as f64) as i32
}

/// The Linux resize repair, run on the UI thread (#3163).
///
/// The webview does not sit in a `GtkFixed`: tauri builds it inside
/// tao's default vertical `GtkBox` (tauri-runtime-wry 2.11.2
/// src/lib.rs:5236-5237 → tao 0.35.0
/// src/platform_impl/linux/window.rs:155-158), and wry packs it
/// expand+fill with `pack_start(webview, true, true, 0)` (wry 0.55.0
/// src/webkitgtk/mod.rs:597-601). The `set_size_request` pin at wry
/// src/webkitgtk/mod.rs:615 belongs to the `GtkFixed` branch (mod.rs:602)
/// and never runs for a tauri window, so no size request limits the
/// window's minimum here.
///
/// The swallow (#3163 evidence 3) happens between `gtk_window_resize`
/// and X: the call arrives on the live mapped window but produces no
/// ConfigureRequest. The repair drives the toplevel and its `GdkWindow`
/// directly; a direct ConfigureRequest is honored by the window manager
/// (#3163 evidence 4).
///
/// The webview content follows the applied size through the box's own
/// expand+fill layout: a run on X11/mutter with no content-size hook
/// showed the WebKitGTK snapshot following an 800×600 → 1024×768 →
/// 640×480 resize sequence (#3164 round 4; no size request is set, so
/// the window's minimum stays free — #3164 G1.3).
#[cfg(target_os = "linux")]
fn resize_repair_linux(
    web_view: &webkit2gtk::WebView,
    width: i32,
    height: i32,
) -> Result<(), String> {
    // `upcast`/`downcast` live on glib's `Cast` trait in glib 0.18;
    // `WidgetExt` provides `toplevel`; `GtkWindowExt` provides
    // `Window::resize` (gtk-0.18.2 src/auto/window.rs:1083).
    // `GdkWindow::resize` is an inherent method (gdk-0.18.2
    // src/auto/window.rs:882) and needs no trait in scope.
    use gtk::prelude::{Cast, GtkWindowExt, WidgetExt};

    // Resize the toplevel and its GdkWindow directly; the GdkWindow call
    // emits the ConfigureRequest that GTK's own resize path never sent
    // (#3163 evidence 4).
    let widget: gtk::Widget = web_view.clone().upcast();
    let toplevel = widget
        .toplevel()
        .ok_or_else(|| "resize repair: webview has no toplevel window".to_string())?;
    let window: gtk::Window = toplevel
        .downcast()
        .map_err(|_| "resize repair: toplevel is not a gtk::Window".to_string())?;
    // Keep the size GTK stores for the widget in step with the GdkWindow
    // (#3164 S4.1): without it, a GTK resize negotiation during the WM
    // round trip could push the old widget size back onto the GdkWindow.
    window.resize(width, height);
    let gdk_window = window
        .window()
        .ok_or_else(|| "resize repair: toplevel window is not realized".to_string())?;
    gdk_window.resize(width, height);
    Ok(())
}

/// Apply a resize in logical pixels and read back the applied outer size in
/// physical pixels (#3158). `set_size` only queues the request on the window
/// system, so the sequence is: skip the wait when the request already
/// matches the current inner size (#3160 G1.1), subscribe to the window's
/// `Resized` signal before applying, drop signals queued by earlier resizes
/// (#3160 S1.1), apply, wait bounded for the confirmation, and when no
/// signal arrives and the inner size never moved, call
/// [`ResizeWindow::repair_resize`] once and wait bounded again (#3163),
/// end the subscription (#3160 S1.2), then read back. The wait never
/// compares
/// the applied size with the requested one: window managers can clamp a
/// request, and the reply must show the size the window system applied, not
/// the size that was asked for. On timeout the read-back still yields the
/// applied size — the window system kept the size and fired no event at all.
pub fn resize_and_read_back(
    window: &impl ResizeWindow,
    width: f64,
    height: f64,
    settle_timeout: std::time::Duration,
) -> Result<(u32, u32), String> {
    let before_inner = window.inner_size().ok();
    let scale = window
        .scale_factor()
        .ok()
        .filter(|scale| scale.is_finite() && *scale > 0.0);
    let already_applied = match (before_inner, scale) {
        (Some((inner_width, inner_height)), Some(scale)) => {
            (width * scale).round() as u32 == inner_width
                && (height * scale).round() as u32 == inner_height
        }
        _ => false,
    };
    let (token, resized) = window.watch_resized()?;
    let result: Result<(), String> = (|| {
        while resized.try_recv().is_ok() {}
        window.set_size(width, height)?;
        if !already_applied {
            match resized.recv_timeout(settle_timeout) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let requested_inner = scale.map(|scale| {
                        (
                            (width * scale).round() as u32,
                            (height * scale).round() as u32,
                        )
                    });
                    if resize_was_swallowed(before_inner, window.inner_size().ok(), requested_inner)
                    {
                        // The request landed nowhere: the inner size is
                        // still exactly the old one although the request
                        // asked for a different size (#3163). Let the
                        // platform force it, then wait once more so the
                        // read-back below can report the repaired size.
                        log::debug!(
                            "e2e-control window: resize swallowed; applying the platform repair"
                        );
                        window.repair_resize(width, height)?;
                        let _ = resized.recv_timeout(settle_timeout);
                    } else {
                        // No `Resized` signal, but the size moved (or the
                        // request was a true no-op): the window system kept
                        // the size and fired no event. Reading back now
                        // yields the applied size either way.
                        log::debug!(
                            "e2e-control window: resize not signalled within {settle_timeout:?}; reading back"
                        );
                    }
                }
            }
        }
        Ok(())
    })();
    window.unwatch(token);
    result?;
    window.outer_size()
}

/// Decide whether the window system swallowed a resize request (#3163):
/// the request asked for a different size than the current inner size, and
/// after the settle wait the inner size is still exactly the old one. A
/// window manager clamp to any other size is a legitimate apply — the
/// read-back contract is the applied size, whatever it is (#3160). An
/// unreadable size never triggers the repair: there is nothing to compare.
pub fn resize_was_swallowed(
    before_inner: Option<(u32, u32)>,
    after_inner: Option<(u32, u32)>,
    requested_inner: Option<(u32, u32)>,
) -> bool {
    match (before_inner, after_inner, requested_inner) {
        (Some(before), Some(after), Some(requested)) => after == before && requested != before,
        _ => false,
    }
}

/// Show/hide and resize the main window of the isolated instance (#2903).
/// Replies with the actual post-apply state — window managers clamp size
/// requests, so the read-back is what the harness should trust. A resize
/// waits for the window system to signal that it applied the new size before
/// reading it back, because `set_size` returns before the apply lands and an
/// immediate read-back can report the previous size (#3158).
pub(crate) async fn handle_window(body: WindowBody) -> Result<JsonReply, Infallible> {
    use tauri::Manager;

    let (visible, width, height) = match plan_window(&body) {
        WindowPlan::Apply {
            visible,
            width,
            height,
        } => (visible, width, height),
        WindowPlan::Reject(message) => return Ok(json_error(StatusCode::BAD_REQUEST, message)),
    };
    let Some(app) = crate::state::get_app_handle() else {
        return Ok(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "No running Tauri app in this process",
        ));
    };
    let Some(window) = app.get_webview_window("main") else {
        return Ok(json_error(StatusCode::NOT_FOUND, "main window not found"));
    };
    if let Some(visible) = visible {
        let result = if visible {
            window.show()
        } else {
            window.hide()
        };
        if let Err(error) = result {
            return Ok(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("show/hide failed: {error}"),
            ));
        }
    }
    if let (Some(width), Some(height)) = (width, height) {
        // The wait for the window system's `Resized` signal blocks; keep the
        // async runtime thread free.
        let resize_window = window.clone();
        let applied = tokio::task::spawn_blocking(move || {
            resize_and_read_back(&resize_window, width, height, RESIZE_SETTLE_TIMEOUT)
        })
        .await
        .map_err(|_| "resize task panicked".to_string());
        let applied = match applied {
            Ok(applied) => applied,
            Err(message) => {
                return Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, message));
            }
        };
        let reply = window_state_reply(
            window.is_visible().map_err(|error| error.to_string()),
            applied,
            window.scale_factor().map_err(|error| error.to_string()),
        );
        return Ok(match reply {
            Ok(state) => json_ok(&state),
            Err(message) => json_error(StatusCode::INTERNAL_SERVER_ERROR, message),
        });
    }
    let reply = window_state_reply(
        window.is_visible(),
        window.outer_size().map(|size| (size.width, size.height)),
        window.scale_factor(),
    );
    Ok(match reply {
        Ok(state) => json_ok(&state),
        Err(message) => json_error(StatusCode::INTERNAL_SERVER_ERROR, message),
    })
}

/// Build the `200` reply of `POST /api/e2e-control/window` from the read-back
/// calls (#2903 G1.1). Any failed call yields an error naming it, so a `200`
/// always carries real values. `size` is the physical outer size in pixels;
/// the reply converts it to logical pixels with `scale`.
pub fn window_state_reply<E: std::fmt::Display>(
    visible: Result<bool, E>,
    size: Result<(u32, u32), E>,
    scale: Result<f64, E>,
) -> Result<serde_json::Value, String> {
    let visible = visible.map_err(|error| format!("is_visible failed: {error}"))?;
    let (width, height) = size.map_err(|error| format!("outer_size failed: {error}"))?;
    let scale = scale.map_err(|error| format!("scale_factor failed: {error}"))?;
    if !(scale.is_finite() && scale > 0.0) {
        return Err(format!("scale_factor failed: invalid scale {scale}"));
    }
    Ok(serde_json::json!({
        "visible": visible,
        "width": f64::from(width) / scale,
        "height": f64::from(height) / scale,
    }))
}
