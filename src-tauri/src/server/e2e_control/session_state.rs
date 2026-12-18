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

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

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

/// Sessions whose pin is active. While held, the live provisioning pipeline
/// must not overwrite the pin: its status and runtime-state updates would
/// otherwise clobber the captured state milliseconds after the hold, so the
/// snapshot screen timed out waiting for the failed loader on every OS.
fn held_set() -> &'static Mutex<HashSet<String>> {
    static HELD: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    HELD.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Whether `session_id`'s pin is active (guards the pipeline's updates).
pub(crate) fn is_session_state_held(session_id: &str) -> bool {
    held_set().lock().unwrap().contains(session_id)
}

pub(crate) fn mark_session_state_held(session_id: &str) {
    held_set().lock().unwrap().insert(session_id.to_string());
}

pub(crate) fn clear_session_state_held(session_id: &str) {
    held_set().lock().unwrap().remove(session_id);
}

async fn apply_pin(
    session_ref: String,
    manager: &Arc<AgentSessionManager>,
    pin: SessionStatePin,
    held: bool,
) -> Result<JsonReply, warp::Rejection> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    // A release must clear the hold before its own pin updates, and a hold
    // must mark only after its own updates, so neither passes through the
    // pipeline guards below twice.
    if !held {
        clear_session_state_held(&session_id);
    }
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
    if held {
        mark_session_state_held(&session_id);
    }
    Ok(json_ok(&serde_json::json!({ "applied": true })))
}

pub(crate) async fn handle_session_state_hold(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: SessionStateHoldBody,
) -> Result<JsonReply, warp::Rejection> {
    apply_pin(session_ref, &manager, plan_session_state_hold(&body), true).await
}

pub(crate) async fn handle_session_state_release(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, warp::Rejection> {
    apply_pin(session_ref, &manager, plan_session_state_release(), false).await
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
    fn held_set_tracks_mark_and_clear() {
        clear_session_state_held("held-guard-test-session");
        assert!(!is_session_state_held("held-guard-test-session"));
        mark_session_state_held("held-guard-test-session");
        assert!(is_session_state_held("held-guard-test-session"));
        clear_session_state_held("held-guard-test-session");
        assert!(!is_session_state_held("held-guard-test-session"));
    }
}
