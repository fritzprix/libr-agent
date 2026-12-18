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

use std::sync::Arc;

use serde::Deserialize;
use warp::http::StatusCode;

use crate::agent::runtime_state::SessionRuntimeState;
use crate::agent::AgentSessionManager;
use crate::repositories::SessionStatus;
use crate::server::handlers::helpers::resolve_http_session_ref;

use super::handlers::{json_error, json_ok, JsonReply};

/// Error shown on the held failed loader when the screen supplies none.
pub(crate) const DEFAULT_HOLD_ERROR: &str = "E2E: simulated session provisioning failure (#3601)";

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

async fn apply_pin(
    session_ref: String,
    manager: &Arc<AgentSessionManager>,
    pin: SessionStatePin,
) -> Result<JsonReply, warp::Rejection> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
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
    apply_pin(session_ref, &manager, plan_session_state_hold(&body)).await
}

pub(crate) async fn handle_session_state_release(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, warp::Rejection> {
    apply_pin(session_ref, &manager, plan_session_state_release()).await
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
}
