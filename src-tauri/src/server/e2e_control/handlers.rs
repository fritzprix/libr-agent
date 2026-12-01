//! E2E control plane handlers (debug builds only).
//!
//! Routes let an unattended harness observe and answer the two blocking
//! interactions a session can wait on:
//!
//! - the shared user prompt (#2543: `ui__askUser` / secret requests),
//! - pending tool-approval requests, and
//! - a waiting circuit-breaker Resume (#2901, `ui__resumeCircuitBreak` path —
//!   distinct from the Session API `POST /api/sessions/:id/resume` reload).
//!
//! Plus one dialog hook: `POST /picker` arms a one-shot override that
//! resolves the next native open/save dialog (#2903).
//!
//! Plus one window hook: `POST /window` shows/hides and resizes the main
//! window of the isolated debug instance (#2903 AC2).
//!
//! Every route sits behind [`capability_guard`], a pure filter that takes the
//! capability as a parameter — no env or process-global reads inside — so it
//! is directly unit-testable with `warp::test::request`:
//!
//! - no capability (control plane disabled) → `404 not found`,
//! - wrong or missing header → `403` via [`AccessDenied`].
//!
//! The route set itself only exists in debug binaries: `server/mod.rs` gates
//! the whole module behind `#[cfg(debug_assertions)]`.

use std::convert::Infallible;
use std::sync::mpsc;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use warp::http::StatusCode;
use warp::{Filter, Rejection, Reply};

use crate::agent::session_manager::{
    approvals::{list_pending_approvals_in, respond_tool_approval},
    pending_user_prompt_in, PendingApprovalSummary,
};
use crate::agent::state::PendingUserPromptSummary;
use crate::agent::AgentSessionManager;
use crate::server::access_guard::AccessDenied;
use crate::server::e2e_control::circuit_break::{
    pending_circuit_break, resume_circuit_break_message, PendingCircuitBreak,
};
use crate::server::e2e_control::token::{capability_token, header_matches};
use crate::server::handlers::helpers::resolve_http_session_ref;

// Answering a user prompt is shared with the release Session API route
// (`POST /api/sessions/:id/channel/prompt`); re-exported so the debug plane
// and its tests keep importing from this module.
pub use crate::server::handlers::prompts::{
    plan_user_prompt_action, PlannedPromptAction, UserPromptBody,
};

/// Guard filter: 404 when the control plane is disabled, 403 when the
/// capability header is missing or wrong. Pure — the capability is passed in.
pub fn capability_guard(
    capability: Option<String>,
) -> impl Filter<Extract = (), Error = Rejection> + Clone {
    warp::header::headers_cloned()
        .and_then(move |headers: warp::http::HeaderMap| {
            let capability = capability.clone();
            async move {
                match capability.as_deref() {
                    None => Err(warp::reject::not_found()),
                    Some(expected) if header_matches(&headers, expected) => Ok(()),
                    Some(_) => Err(warp::reject::custom(AccessDenied {
                        reason: "missing or invalid e2e control capability",
                    })),
                }
            }
        })
        .untuple_one()
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct E2eControlStatus {
    pub enabled: bool,
    pub debug_build: bool,
    pub loopback_only: bool,
    pub build_sha: &'static str,
    pub build_dirty: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInteractionsSnapshot {
    pub session_id: String,
    pub pending_user_prompt: Option<PendingUserPromptSummary>,
    pub pending_approvals: Vec<PendingApprovalSummary>,
    pub pending_circuit_break: Option<PendingCircuitBreak>,
}

/// The circuit break waiting for a Resume click, read from the session's
/// in-memory message cache. `None` for an unknown session or no waiting break.
async fn pending_circuit_break_in(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Option<PendingCircuitBreak> {
    let messages = {
        let active = manager.active_sessions().read().await;
        active.get(session_id)?.messages.clone()
    };
    let messages = messages.read().await;
    pending_circuit_break(&messages)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalBody {
    pub tool_call_id: String,
    pub approved: bool,
}

pub(crate) type JsonReply = warp::reply::WithStatus<warp::reply::Json>;

pub(crate) fn json_ok<T: Serialize>(body: &T) -> JsonReply {
    warp::reply::with_status(warp::reply::json(body), StatusCode::OK)
}

pub(crate) fn json_error(status: StatusCode, error: impl Into<String>) -> JsonReply {
    warp::reply::with_status(
        warp::reply::json(&serde_json::json!({ "error": error.into() })),
        status,
    )
}

async fn handle_status() -> Result<JsonReply, Infallible> {
    // Reaching this handler means the capability guard passed, i.e. the
    // control plane is enabled in this debug process.
    Ok(json_ok(&E2eControlStatus {
        enabled: true,
        debug_build: cfg!(debug_assertions),
        loopback_only: true,
        build_sha: crate::build_provenance::BUILD_SHA,
        build_dirty: crate::build_provenance::build_dirty(),
    }))
}

async fn handle_get_interactions(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    if !manager
        .active_sessions()
        .read()
        .await
        .contains_key(&session_id)
    {
        return Ok(json_error(
            StatusCode::NOT_FOUND,
            format!("Session not found: {session_id}"),
        ));
    }
    let snapshot = SessionInteractionsSnapshot {
        session_id: session_id.clone(),
        pending_user_prompt: pending_user_prompt_in(manager.as_ref(), &session_id).await,
        pending_approvals: list_pending_approvals_in(manager.active_sessions(), &session_id).await,
        pending_circuit_break: pending_circuit_break_in(manager.as_ref(), &session_id).await,
    };
    Ok(json_ok(&snapshot))
}

async fn handle_user_prompt(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: UserPromptBody,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };

    let pending = pending_user_prompt_in(manager.as_ref(), &session_id).await;
    let planned = match plan_user_prompt_action(pending.as_ref(), &body) {
        Ok(planned) => planned,
        Err((status, error)) => return Ok(json_error(status, error)),
    };

    let delivered = match planned {
        PlannedPromptAction::Answer(answer) => {
            match manager
                .answer_user_prompt(&session_id, &body.request_id, answer)
                .await
            {
                Ok(delivered) => delivered,
                Err(error) => return Ok(json_error(StatusCode::CONFLICT, error)),
            }
        }
        PlannedPromptAction::Cancel => {
            match manager
                .cancel_user_prompt(&session_id, &body.request_id)
                .await
            {
                Ok(delivered) => delivered,
                Err(error) => return Ok(json_error(StatusCode::CONFLICT, error)),
            }
        }
    };

    Ok(json_ok(&serde_json::json!({ "delivered": delivered })))
}

/// Body for `POST /api/e2e-control/picker`: exactly one of `path` / `cancel`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PickerBody {
    pub path: Option<String>,
    pub cancel: Option<bool>,
}

/// Decide the picker override from the request body. Extracted as a pure
/// function so the validation is covered by tests.
pub fn plan_picker_override(
    body: &PickerBody,
) -> Result<crate::e2e_picker::PickerOverride, (StatusCode, String)> {
    let cancel = body.cancel.unwrap_or(false);
    match (
        body.path.as_deref().filter(|p| !p.trim().is_empty()),
        cancel,
    ) {
        (Some(path), false) => Ok(crate::e2e_picker::PickerOverride::Path {
            path: path.to_string(),
        }),
        (None, true) => Ok(crate::e2e_picker::PickerOverride::Cancel),
        (Some(_), true) => Err((
            StatusCode::BAD_REQUEST,
            "Provide either path or cancel, not both".to_string(),
        )),
        (None, false) => Err((
            StatusCode::BAD_REQUEST,
            "Provide path or cancel=true".to_string(),
        )),
    }
}

async fn handle_picker(body: PickerBody) -> Result<JsonReply, Infallible> {
    match plan_picker_override(&body) {
        Ok(override_) => {
            crate::e2e_picker::set_picker_override(override_);
            Ok(json_ok(&serde_json::json!({ "ok": true })))
        }
        Err((status, error)) => Ok(json_error(status, error)),
    }
}

/// Consume the currently armed one-shot picker override (same `take_picker_override`
/// path used by `download_commands::save_bytes_via_dialog` and the frontend wrapper).
async fn handle_picker_take() -> Result<JsonReply, Infallible> {
    let override_ = crate::e2e_picker::take_picker_override();
    Ok(json_ok(&serde_json::json!({ "override": override_ })))
}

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
    /// Bring the webview content up to the size the window system actually
    /// applied (#3163 G1.2). Called after every resize request settles,
    /// before the read-back. The default does nothing; Linux allocates the
    /// webview widget at the applied size, because wry leaves it at its
    /// creation size inside a `GtkFixed` that never resizes children.
    fn sync_webview_size(&self) -> Result<(), String> {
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
    /// Linux (#3163 G1.2): allocate the webview widget at the inner size
    /// the window system applied, so the WebKitGTK content follows every
    /// resize — the repaired one and the ones that landed through the
    /// normal path. The one-shot `size_allocate` persists because the
    /// webview is an expand+fill child of tao's default `GtkBox` (see
    /// `resize_repair_linux`), and that box re-allocates every child
    /// from its own size on each later layout pass (gtk+-3.0 3.24.41
    /// gtk/gtkbox.c:493 `gtk_box_size_allocate_no_center`, :736 width,
    /// :797 fill height). No `set_size_request` is used: a child size
    /// request would constrain the window's minimum and block shrinks.
    #[cfg(target_os = "linux")]
    fn sync_webview_size(&self) -> Result<(), String> {
        let (inner, scale) = self
            .inner_size()
            .map(|size| (size.width, size.height))
            .and_then(|inner| self.scale_factor().map(|scale| (inner, scale)))
            .map_err(|error| format!("sync_webview_size failed to read sizes: {error}"))?;
        if !(scale.is_finite() && scale > 0.0) {
            return Err(format!("sync_webview_size: invalid scale {scale}"));
        }
        let (width, height) = (
            clamp_logical((inner.0 as f64) / scale),
            clamp_logical((inner.1 as f64) / scale),
        );
        with_linux_webview_blocking(self, "sync_webview_size", move |widget| {
            use gtk::prelude::WidgetExt;
            widget.size_allocate(&gtk::Allocation::new(0, 0, width, height));
            Ok(())
        })
    }
    fn outer_size(&self) -> Result<(u32, u32), String> {
        self.outer_size()
            .map(|size| (size.width, size.height))
            .map_err(|error| format!("outer_size failed: {error}"))
    }
}

/// How long a resize repair or webview size sync waits for its
/// `with_webview` call to run on the UI thread (#3163). The UI loop is
/// live whenever a window exists; a timeout means the loop is wedged and
/// the handler must answer with an error instead of hanging.
#[cfg(target_os = "linux")]
const REPAIR_UI_CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Run `f` with the window's live webview widget on the UI thread and
/// wait for it, bounded by [`REPAIR_UI_CALL_TIMEOUT`] (#3163 G2.1 — both
/// Linux size operations share this channel + `with_webview` + timed
/// receive plumbing).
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

/// Clamp a logical pixel size into the range GTK accepts for a size
/// request (#3163).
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
/// expand+fill layout plus [`ResizeWindow::sync_webview_size`]
/// (`size_allocate`; never a size request, so the window's minimum stays
/// free — #3164 G1.3).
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
    // emits the ConfigureRequest that GTK's own resize path never sent.
    let widget: gtk::Widget = web_view.clone().upcast();
    let toplevel = widget
        .toplevel()
        .ok_or_else(|| "resize repair: webview has no toplevel window".to_string())?;
    let window: gtk::Window = toplevel
        .downcast()
        .map_err(|_| "resize repair: toplevel is not a gtk::Window".to_string())?;
    window.resize(width, height);
    if let Some(gdk_window) = window.window() {
        gdk_window.resize(width, height);
    }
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
/// bring the webview content to the applied size with
/// [`ResizeWindow::sync_webview_size`] (#3163 G1.2), end the subscription
/// (#3160 S1.2), then read back. The wait never compares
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
        // Whatever path settled above — normal apply, clamp, no-op, or
        // repair — the webview content must follow the size the window
        // system applied, not the one that was asked for (#3163 G1.2).
        window.sync_webview_size()?;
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
async fn handle_window(body: WindowBody) -> Result<JsonReply, Infallible> {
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

/// Map a tool-approval rejection message to the HTTP status the handler
/// answers with. Extracted so the status mapping is covered by tests.
pub fn tool_approval_error_status(message: &str) -> StatusCode {
    if message.contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    }
}

async fn handle_tool_approval(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: ToolApprovalBody,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    match respond_tool_approval(
        manager.as_ref(),
        &session_id,
        &body.tool_call_id,
        body.approved,
    )
    .await
    {
        Ok(()) => Ok(json_ok(&serde_json::json!({ "ok": true }))),
        Err(error) => Ok(json_error(tool_approval_error_status(&error), error)),
    }
}

/// Drive the circuit-breaker Resume path (#2901): inject the same assistant
/// `ui__resumeCircuitBreak` tool-call message the GUI Resume button sends.
/// Distinct from the Session API reload route `POST /api/sessions/:id/resume`
/// (#2898), which does not touch the circuit-breaker dialog.
async fn handle_circuit_break_resume(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    let pending = pending_circuit_break_in(manager.as_ref(), &session_id).await;
    let (tool_name, repetition_count, kind) = match plan_circuit_break_resume(pending) {
        Ok(plan) => plan,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    let message = resume_circuit_break_message(&session_id, &tool_name, repetition_count, &kind);
    match manager.handle_llm_response(session_id, message).await {
        Ok(()) => Ok(json_ok(&serde_json::json!({
            "ok": true,
            "resumedTool": tool_name,
            "repetitionCount": repetition_count,
        }))),
        Err(error) => Ok(json_error(StatusCode::CONFLICT, error)),
    }
}

/// The pure dispatch decision behind [`handle_circuit_break_resume`]: a
/// session with no waiting circuit breaker is rejected with 409, and a
/// waiting one yields the tool name, repetition count, and cause kind
/// (#2957) to inject. Tested directly because a live `AgentSessionManager`
/// needs a Tauri `AppHandle` that integration tests cannot construct.
pub fn plan_circuit_break_resume(
    pending: Option<PendingCircuitBreak>,
) -> Result<(String, u64, String), (StatusCode, &'static str)> {
    match pending {
        Some(pending) => Ok((pending.tool_name, pending.repetition_count, pending.kind)),
        None => Err((
            StatusCode::CONFLICT,
            "no circuit breaker is waiting for resume on this session",
        )),
    }
}

/// Routes for the E2E control plane, using this process's capability token.
/// Production wiring goes through
/// [`e2e_control_guarded_routes`](super::e2e_control_guarded_routes), which
/// adds the loopback Host guard and the loopback peer guard.
pub fn e2e_control_routes(
    agent_manager: impl Filter<Extract = (Arc<AgentSessionManager>,), Error = Infallible> + Clone + Send,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    e2e_control_routes_with_capability(capability_token().map(str::to_string), agent_manager)
}

/// Same routes with the capability passed in explicitly, so tests exercise
/// the real route set (paths, guards, handlers) without touching the
/// process-global token.
pub fn e2e_control_routes_with_capability(
    capability: Option<String>,
    agent_manager: impl Filter<Extract = (Arc<AgentSessionManager>,), Error = Infallible> + Clone + Send,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    let guarded = capability_guard(capability.clone());

    // GET /api/e2e-control/status
    let status = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("status"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::get())
        .and_then(handle_status);

    // GET /api/e2e-control/sessions/:ref/interactions
    let interactions = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("interactions"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::get())
        .and(agent_manager.clone())
        .and_then(handle_get_interactions);

    // POST /api/e2e-control/sessions/:ref/user-prompts
    let user_prompt = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("user-prompts"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(agent_manager.clone())
        .and(super::super::routes::json_body())
        .and_then(handle_user_prompt);

    // POST /api/e2e-control/sessions/:ref/tool-approvals
    let tool_approval = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("tool-approvals"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(agent_manager.clone())
        .and(super::super::routes::json_body())
        .and_then(handle_tool_approval);

    // POST /api/e2e-control/sessions/:ref/circuit-break-resume
    let circuit_break_resume = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("circuit-break-resume"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(agent_manager.clone())
        .and_then(handle_circuit_break_resume);

    // UI automation routes (#2902) live in `ui.rs` and use the same
    // `capability_guard(capability)` filter, so the pins in the gating tests
    // cover them.
    let ui = super::ui::ui_routes(capability.clone(), agent_manager);

    // POST /api/e2e-control/picker (no agent manager: resolves the next native dialog)
    let picker = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("picker"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_picker);

    // POST /api/e2e-control/picker/take (consume one-shot override for verification/cleanup)
    let picker_take = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("picker"))
        .and(warp::path("take"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and_then(handle_picker_take);

    // POST /api/e2e-control/window (no agent manager: show/hide + resize the main window, #2903)
    let window = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("window"))
        .and(warp::path::end())
        .and(guarded)
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_window);

    status
        .or(interactions)
        .or(user_prompt)
        .or(tool_approval)
        .or(circuit_break_resume)
        .or(picker)
        .or(picker_take)
        .or(window)
        .or(ui)
}
