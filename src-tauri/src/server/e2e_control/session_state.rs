//! Debug-only pin/restore of a session's visible state (#3601).
//!
//! The blocking loader's failed state lives in a one-round-trip window in
//! production: a Docker provisioning failure emits the failed runtime state
//! and then flips the session status to `Error` (`docker_provisioning.rs`),
//! which swaps the loader out. The UI snapshot runner therefore had no way to
//! `waitFor` it. These routes hold the session status and runtime state for
//! the capture and restore them on release. They ride the existing debug e2e
//! control plane and its session-ref resolution, so no second control plane
//! appears.
//!
//! A hold waits for an in-flight provisioning to settle before pinning:
//! session creation starts proxy creation and background MCP discovery, and
//! their completion updates would otherwise overwrite the pin milliseconds
//! later (CI saw `Failed` at sequence 3 replaced by `Ready` at sequence 7).

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;
use warp::http::StatusCode;

use crate::agent::runtime_state::{SessionRuntimePhase, SessionRuntimeState};
use crate::agent::AgentSessionManager;
use crate::repositories::SessionStatus;
use crate::server::handlers::helpers::resolve_http_session_ref;

use super::handlers::{json_error, json_ok, JsonReply};

/// Error shown on the held failed loader when the screen supplies none.
pub(crate) const DEFAULT_HOLD_ERROR: &str = "E2E: simulated session provisioning failure (#3601)";

/// Upper bound for waiting on an in-flight provisioning to settle before
/// pinning. The CI mock provisioning settles in milliseconds; a real Docker
/// startup can hang until the discovery timeout, after which the pin is
/// applied best-effort anyway.
pub(crate) const SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
const SETTLE_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Deserialize)]
pub struct SessionStateHoldBody {
    /// Optional error text for the held failed loader.
    #[serde(default)]
    pub error: Option<String>,
}

/// The pinned `(status, runtime state)` pair of one hold or release request.
pub(crate) type SessionStatePin = (SessionStatus, SessionRuntimeState);

/// Map a hold body to the pinned status and runtime state. Kept pure so the
/// mapping is covered by unit tests.
pub(crate) fn plan_session_state_hold(body: &SessionStateHoldBody) -> SessionStatePin {
    (
        SessionStatus::Provisioning,
        SessionRuntimeState::failed(
            body.error
                .clone()
                .filter(|error| !error.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_HOLD_ERROR.to_string()),
        ),
    )
}

/// The restored `(status, runtime state)` pair of a release request.
pub(crate) fn plan_session_state_release() -> SessionStatePin {
    (SessionStatus::Idle, SessionRuntimeState::builtin_ready())
}

/// A provisioning has settled when its runtime state can no longer be
/// overwritten by an earlier-phase completion update: the phase is terminal
/// or serving. `NotStarted`, `Hydrating`, and `Initializing` are in flight.
pub(crate) fn is_settled_phase(phase: SessionRuntimePhase) -> bool {
    matches!(
        phase,
        SessionRuntimePhase::Ready | SessionRuntimePhase::Degraded | SessionRuntimePhase::Failed
    )
}

/// Wait for the session's in-flight provisioning to settle so the pin that
/// follows is the session's final runtime state (#3601: the background MCP
/// discovery completion overwrote a one-shot `Failed` pin with `Ready` a few
/// milliseconds after it was applied, and the snapshot never saw the loader).
/// Pins best-effort when the wait times out.
async fn wait_for_provisioning_settle(manager: &Arc<AgentSessionManager>, session_id: &str) {
    let deadline = Instant::now() + SETTLE_TIMEOUT;
    loop {
        if is_settled_phase(manager.get_runtime_state(session_id).await.phase) {
            return;
        }
        if Instant::now() >= deadline {
            return;
        }
        tokio::time::sleep(SETTLE_POLL).await;
    }
}

/// Resolve the request's session ref once, mapping the failure to the reply
/// the caller returns. Resolution lives in the handlers, not in `apply_pin`,
/// so the hold path does not look the same ref up twice: it already holds the
/// id when it waits for the provisioning settle (#3648 S1.1).
async fn resolved_session_id(session_ref: &str) -> Result<String, JsonReply> {
    match resolve_http_session_ref(session_ref).await {
        Ok(id) => Ok(id),
        Err((status, error)) => Err(json_error(status, error)),
    }
}

async fn apply_pin(
    session_id: String,
    manager: &Arc<AgentSessionManager>,
    pin: SessionStatePin,
) -> Result<JsonReply, warp::Rejection> {
    let (status, runtime_state) = pin;
    if let Err(error) = manager
        .update_session_status_for_e2e(&session_id, status)
        .await
    {
        return Ok(json_error(StatusCode::CONFLICT, error));
    }
    manager
        .set_runtime_state_for_e2e(&session_id, runtime_state)
        .await;
    Ok(json_ok(&serde_json::json!({ "applied": true })))
}

pub(crate) async fn handle_session_state_hold(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: SessionStateHoldBody,
) -> Result<JsonReply, warp::Rejection> {
    let session_id = match resolved_session_id(&session_ref).await {
        Ok(id) => id,
        Err(reply) => return Ok(reply),
    };
    wait_for_provisioning_settle(&manager, &session_id).await;
    apply_pin(session_id, &manager, plan_session_state_hold(&body)).await
}

pub(crate) async fn handle_session_state_release(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, warp::Rejection> {
    let session_id = match resolved_session_id(&session_ref).await {
        Ok(id) => id,
        Err(reply) => return Ok(reply),
    };
    apply_pin(session_id, &manager, plan_session_state_release()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_pins_provisioning_with_a_failed_runtime_state() {
        let (status, runtime) = plan_session_state_hold(&SessionStateHoldBody { error: None });
        assert!(matches!(status, SessionStatus::Provisioning));
        assert!(matches!(
            runtime.initialization.result,
            crate::agent::runtime_state::SessionRuntimeInitResult::Failed
        ));
        assert_eq!(
            runtime.initialization.error.as_deref(),
            Some(DEFAULT_HOLD_ERROR)
        );
    }

    #[test]
    fn hold_keeps_a_screen_supplied_error() {
        let (_, runtime) = plan_session_state_hold(&SessionStateHoldBody {
            error: Some("boom".to_string()),
        });
        assert_eq!(runtime.initialization.error.as_deref(), Some("boom"));
    }

    #[test]
    fn hold_falls_back_for_a_blank_error() {
        let (_, runtime) = plan_session_state_hold(&SessionStateHoldBody {
            error: Some("  ".to_string()),
        });
        assert_eq!(
            runtime.initialization.error.as_deref(),
            Some(DEFAULT_HOLD_ERROR)
        );
    }

    #[test]
    fn release_restores_idle_and_ready() {
        let (status, runtime) = plan_session_state_release();
        assert!(matches!(status, SessionStatus::Idle));
        assert!(matches!(
            runtime.phase,
            crate::agent::runtime_state::SessionRuntimePhase::Ready
        ));
    }

    #[test]
    fn settled_phases_are_terminal_or_serving_only() {
        use crate::agent::runtime_state::SessionRuntimePhase::*;
        assert!(is_settled_phase(Ready));
        assert!(is_settled_phase(Degraded));
        assert!(is_settled_phase(Failed));
        assert!(!is_settled_phase(NotStarted));
        assert!(!is_settled_phase(Hydrating));
        assert!(!is_settled_phase(Initializing));
    }
}
