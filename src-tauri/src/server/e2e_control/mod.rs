//! Loopback-only HTTP control plane for unattended Session API E2E.
//!
//! Compile-time gated behind `#[cfg(all(debug_assertions, feature = "gui"))]` by
//! `server/mod.rs` (the Tauri window types need `gui`), so
//! release binaries cannot serve these routes at all. At runtime (debug builds)
//! the control plane additionally requires `LIBRAGENT_E2E_CONTROL=1` and an
//! explicit `LIBRAGENT_DATA_DIR`, and every request must carry the per-process
//! capability token in the `X-LibrAgent-E2E-Control` header.

mod circuit_break;
mod devices_seed;
mod fail_invoke;
mod handlers;
mod interactions;
mod invoke_delay;
mod respond_invoke;
mod scheduled_tasks;
mod session_state;
mod token;
pub mod ui;
pub mod ui_plan;
mod ui_snapshot;
mod window;

use std::convert::Infallible;
use std::sync::Arc;

use warp::{Filter, Rejection, Reply};

use crate::agent::AgentSessionManager;

pub use circuit_break::{pending_circuit_break, resume_circuit_break_message, PendingCircuitBreak};

/// Consume one armed invoke failure for `command` (#3604). Called by the
/// always-compiled `e2e_ui_bridge::e2e_take_invoke_failure` Tauri command in
/// debug builds.
pub fn take_invoke_failure(command: &str) -> bool {
    fail_invoke::take(command)
}

/// Consume one armed canned response for `command` (#3798). Called by the
/// always-compiled `e2e_ui_bridge::e2e_take_invoke_response` Tauri command in
/// debug builds.
pub fn take_invoke_response(command: &str) -> Option<serde_json::Value> {
    respond_invoke::take(command)
}

/// Consume one armed invoke delay for `command` (#3825). Called by the
/// always-compiled `e2e_ui_bridge::e2e_take_invoke_delay` Tauri command in
/// debug builds.
pub fn take_invoke_delay(command: &str) -> Option<u64> {
    let delay = invoke_delay::take(command);
    // #3825: trace every probe outcome so a runner timeout can be told apart
    // from "delay never consumed" in app.log (the frontend probes bypass the
    // RustBackendClient invoke log).
    log::debug!(
        "[e2e-control] invoke-delay take {command}: {}",
        match delay {
            Some(ms) => format!("{ms}ms consumed"),
            None => "nothing armed".to_string(),
        }
    );
    delay
}
pub use handlers::{
    capability_guard, e2e_control_routes, e2e_control_routes_with_capability,
    plan_circuit_break_resume, plan_picker_override, plan_user_prompt_action, plan_window,
    resize_and_read_back, resize_was_swallowed, tool_approval_error_status, window_state_reply,
    E2eControlStatus, PickerBody, PlannedPromptAction, ResizeWindow, SessionInteractionsSnapshot,
    UserPromptBody, WindowBody, WindowPlan,
};
pub use token::{
    capability_token, constant_time_eq, e2e_control_enabled, explicit_data_dir, header_matches,
    init_capability_token, E2E_CONTROL_CAPABILITY_FILE, E2E_CONTROL_HEADER,
};
pub use ui::{
    clamp_to_viewport, desktop_args, element_center, parse_wait_condition, plan_input,
    plan_navigate, plan_navigate_path, plan_panel_name, verify_window_input_safety,
    window_viewport_geometry, ElementsBody, InputBody, InputPlan, InputTarget, NavigateBody,
    NavigatePlan, ViewportGeometry, ViewportRect, WaitBody, WaitCondition, ZOrderedWindowFact,
};

/// The production guard chain for the E2E control plane: loopback Host/Origin
/// guard, then loopback peer guard, then the capability-guarded routes.
///
/// `server/routes.rs` and the integration tests both build this exact chain
/// from this single function, so removing either guard from the wiring makes
/// the tests fail instead of silently widening exposure.
pub fn e2e_control_guarded_routes(
    agent_manager: impl Filter<Extract = (Arc<AgentSessionManager>,), Error = Infallible> + Clone + Send,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    e2e_control_guarded_routes_with_capability(
        capability_token().map(str::to_string),
        agent_manager,
    )
}

/// Same chain with the capability passed in explicitly (tests must not touch
/// the process-global token).
pub fn e2e_control_guarded_routes_with_capability(
    capability: Option<String>,
    agent_manager: impl Filter<Extract = (Arc<AgentSessionManager>,), Error = Infallible> + Clone + Send,
) -> impl Filter<Extract = (impl Reply,), Error = Rejection> + Clone {
    crate::server::access_guard::access_guard(false)
        .and(crate::server::access_guard::loopback_peer_guard())
        .and(handlers::e2e_control_routes_with_capability(
            capability,
            agent_manager,
        ))
}
