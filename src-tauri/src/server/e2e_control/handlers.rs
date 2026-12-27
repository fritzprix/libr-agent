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
//! Plus one scheduled-task hook: `POST /scheduled-tasks` and
//! `DELETE /scheduled-tasks/:id` let the UI snapshot runner bind a `GLOBAL`
//! task to the screen's session and remove it again (#3372).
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
//!
//! This module is the facade: capability guard, JSON reply helpers, status
//! and picker handlers, and the route assembly. The session interaction
//! handlers live in `super::interactions` and the window protocol in
//! `super::window`;
//! their public items are re-exported here so
//! `server::e2e_control::handlers::…` stays a stable import path.

use std::convert::Infallible;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use warp::http::StatusCode;
use warp::{Filter, Rejection, Reply};

use crate::agent::AgentSessionManager;
use crate::repositories::settings_repository::SettingsRepository;
use crate::server::access_guard::AccessDenied;
use crate::server::e2e_control::token::{capability_token, header_matches};

use super::devices_seed::handle_devices_seed;
use super::fail_invoke::{handle_fail_invoke, handle_fail_invoke_clear};
use super::interactions::{
    handle_circuit_break_resume, handle_get_interactions, handle_tool_approval, handle_user_prompt,
};
use super::invoke_delay::{handle_invoke_delay, handle_invoke_delay_clear};
use super::respond_invoke::{handle_respond_invoke, handle_respond_invoke_clear};
use super::scheduled_tasks::{handle_scheduled_task_create, handle_scheduled_task_delete};
use super::session_state::{handle_session_state_hold, handle_session_state_release};
use super::window::handle_window;

pub use super::interactions::{
    plan_circuit_break_resume, tool_approval_error_status, SessionInteractionsSnapshot,
};
pub use super::window::{
    plan_window, resize_and_read_back, resize_was_swallowed, window_state_reply, ResizeWindow,
    WindowBody, WindowPlan,
};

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

/// Settings keys seeded by `lifecycle::llm_env_seed` that must survive
/// per-screen UI settings resets in the snapshot runner (#3851).
const SEEDED_SETTING_KEYS: &[&str] = &["serviceConfigs", "preferredModel"];

/// DELETE /api/e2e-control/settings: remove persisted non-seeded UI settings
/// so a screen that saves display/locale/context preferences cannot leak into
/// later snapshot captures (#3851).
async fn handle_settings_reset() -> Result<JsonReply, Infallible> {
    let Some(repo) = crate::state::try_get_settings_repository() else {
        return Ok(json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "settings repository is not initialized",
        ));
    };
    let all = match repo.list().await {
        Ok(rows) => rows,
        Err(error) => {
            return Ok(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to list settings: {error}"),
            ));
        }
    };
    let mut deleted = Vec::new();
    for row in all {
        if SEEDED_SETTING_KEYS.contains(&row.key.as_str()) {
            continue;
        }
        if let Err(error) = repo.delete(&row.key).await {
            return Ok(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to delete setting '{}': {error}", row.key),
            ));
        }
        deleted.push(row.key);
    }
    Ok(json_ok(
        &serde_json::json!({ "ok": true, "deleted": deleted }),
    ))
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
    let ui = super::ui::ui_routes(capability.clone(), agent_manager.clone());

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

    // POST /api/e2e-control/scheduled-tasks: bind a GLOBAL task to the body's
    // session for the UI snapshot `schedule` step (#3372)
    let scheduled_task_create = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("scheduled-tasks"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_scheduled_task_create);

    // DELETE /api/e2e-control/scheduled-tasks/:id: remove the task again;
    // session cleanup only deletes SESSION tasks (#3372)
    let scheduled_task_delete = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("scheduled-tasks"))
        .and(warp::path::param::<String>())
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::delete())
        .and_then(handle_scheduled_task_delete);

    // POST /api/e2e-control/sessions/:ref/state/hold: pin the session status
    // and runtime state so a snapshot screen can capture a transient lifecycle
    // state (the blocking loader's failed state, #3601)
    let state_hold = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("state"))
        .and(warp::path("hold"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(agent_manager.clone())
        .and(super::super::routes::json_body())
        .and_then(handle_session_state_hold);

    // POST /api/e2e-control/sessions/:ref/state/release: restore the pinned
    // status and runtime state (#3601)
    let state_release = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("sessions"))
        .and(warp::path::param::<String>())
        .and(warp::path("state"))
        .and(warp::path("release"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(agent_manager.clone())
        .and_then(handle_session_state_release);
    // POST /api/e2e-control/fail-invoke: arm the next N rejects of a named
    // backend invoke so a failure toast can be captured (#3604)
    let fail_invoke = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("fail-invoke"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_fail_invoke);
    let fail_invoke_clear = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("fail-invoke"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::delete())
        .and_then(handle_fail_invoke_clear);

    // POST /api/e2e-control/respond-invoke: arm a canned result for a named
    // backend invoke so a mount-time toast can be captured (#3798)
    let respond_invoke = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("respond-invoke"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_respond_invoke);
    let respond_invoke_clear = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("respond-invoke"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::delete())
        .and_then(handle_respond_invoke_clear);

    // POST /api/e2e-control/invoke-delay: hold the next N invokes of a named
    // backend command pending so an in-flight window can be captured (#3825)
    let invoke_delay = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("invoke-delay"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_invoke_delay);
    let invoke_delay_clear = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("invoke-delay"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::delete())
        .and_then(handle_invoke_delay_clear);

    // POST /api/e2e-control/devices/seed: insert known_peers rows so the
    // Devices tab renders per-device controls in the snapshot (#3768)
    let devices_seed = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("devices"))
        .and(warp::path("seed"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::post())
        .and(super::super::routes::json_body())
        .and_then(handle_devices_seed);

    // DELETE /api/e2e-control/settings: clear non-seeded UI settings between
    // snapshot screens so saved preferences cannot leak (#3851)
    let settings_reset = warp::path("api")
        .and(warp::path("e2e-control"))
        .and(warp::path("settings"))
        .and(warp::path::end())
        .and(guarded.clone())
        .and(warp::delete())
        .and_then(handle_settings_reset);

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
        .or(scheduled_task_create)
        .or(scheduled_task_delete)
        .or(state_hold)
        .or(state_release)
        .or(fail_invoke)
        .or(fail_invoke_clear)
        .or(respond_invoke)
        .or(respond_invoke_clear)
        .or(invoke_delay)
        .or(invoke_delay_clear)
        .or(devices_seed)
        .or(settings_reset)
        .or(window)
        .or(ui)
}
