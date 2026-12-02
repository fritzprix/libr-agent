//! Single-flight OAuth flow registry and last-outcome tracking (#3040).
//!
//! The loopback callback port is shared process-wide, so only one
//! authorization may be in flight at a time. This module owns that slot,
//! the cancellation contract around it, and the last terminal outcome that
//! lets late-mounting UI cards learn how a flow ended.

use serde::Serialize;
use std::sync::OnceLock;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Stable machine-readable error prefixes (#3040 G1.6): the UI classifies
/// cancelled / timed-out / provider-error outcomes by these prefixes and never
/// by substring-matching human-readable text (a provider description such as
/// "The user cancelled the request" must not masquerade as a local cancel).
pub const AUTH_ERROR_PREFIX_CANCELLED: &str = "AUTH_CANCELLED:";
pub const AUTH_ERROR_PREFIX_TIMEOUT: &str = "AUTH_TIMEOUT:";

pub(super) const ERR_CANCELLED: &str = "AUTH_CANCELLED: OAuth authorization cancelled";
const ERR_IN_PROGRESS: &str = "An OAuth authorization is already in progress";

/// One in-flight loopback authorization at a time (shared callback port).
struct ActiveOAuthFlow {
    server_id: String,
    cancel: CancellationToken,
    /// Set under the slot lock right before the token store begins. While
    /// true, `cancel_oauth_flow` is refused: a keychain write already started
    /// (it can block on an unlock prompt) cannot be undone by cancel (#3040
    /// G2.4).
    storing: bool,
}

static ACTIVE_OAUTH_FLOW: OnceLock<Mutex<Option<ActiveOAuthFlow>>> = OnceLock::new();
/// Last terminal outcome per process, kept so a card that mounts after the
/// flow ends (or misses the emit) can still read the ending (#3040 G3.1).
static LAST_OAUTH_OUTCOME: OnceLock<Mutex<Option<OAuthFlowEndedPayload>>> = OnceLock::new();

fn active_oauth_flow() -> &'static Mutex<Option<ActiveOAuthFlow>> {
    ACTIVE_OAUTH_FLOW.get_or_init(|| Mutex::new(None))
}

fn last_oauth_outcome() -> &'static Mutex<Option<OAuthFlowEndedPayload>> {
    LAST_OAUTH_OUTCOME.get_or_init(|| Mutex::new(None))
}

/// Shared lock for every test that touches the process-wide flow statics
/// (tests run in parallel by default). `pub(crate)` so callback tests that
/// drive `begin_oauth_flow` / `cancel_oauth_flow` serialize on the same lock.
#[cfg(test)]
pub(crate) fn flow_test_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Payload for `mcp-oauth-flow-ended` and `take_oauth_flow_last_outcome` (#3040 G3.1).
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OAuthFlowEndedPayload {
    pub server_id: String,
    pub success: bool,
    /// Present on failure: the same `AUTH_*` / provider string returned by
    /// `start_oauth_flow`, so the UI reuses its prefix classifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Begin a single-flight OAuth wait. Fails if another flow already holds the port.
pub async fn begin_oauth_flow(server_id: &str) -> Result<CancellationToken, String> {
    let mut slot = active_oauth_flow().lock().await;
    if slot.is_some() {
        return Err(ERR_IN_PROGRESS.to_string());
    }
    // A new flow supersedes any previous terminal outcome for this slot.
    *last_oauth_outcome().lock().await = None;
    let cancel = CancellationToken::new();
    *slot = Some(ActiveOAuthFlow {
        server_id: server_id.to_string(),
        cancel: cancel.clone(),
        storing: false,
    });
    Ok(cancel)
}

/// Record and return the terminal outcome so every card (including ones
/// without a local promise) can show the correct ending (#3040 G3.1).
pub async fn record_oauth_flow_outcome(
    server_id: &str,
    result: &Result<String, String>,
) -> OAuthFlowEndedPayload {
    let payload = match result {
        Ok(_) => OAuthFlowEndedPayload {
            server_id: server_id.to_string(),
            success: true,
            message: None,
        },
        Err(message) => OAuthFlowEndedPayload {
            server_id: server_id.to_string(),
            success: false,
            message: Some(message.clone()),
        },
    };
    *last_oauth_outcome().lock().await = Some(payload.clone());
    payload
}

/// Take the last terminal outcome for `server_id`, if any (#3040 G3.1 / G4.1).
/// Consuming it prevents a later remount (or Disconnect → remount) from
/// replaying a stale success or error notice.
pub async fn take_oauth_flow_last_outcome(server_id: &str) -> Option<OAuthFlowEndedPayload> {
    let mut slot = last_oauth_outcome().lock().await;
    match slot.as_ref() {
        Some(outcome) if outcome.server_id == server_id => slot.take(),
        _ => None,
    }
}

/// Drop a stored terminal outcome for `server_id` (e.g. on revoke, #3040 G4.1).
pub async fn clear_oauth_flow_last_outcome(server_id: &str) {
    let mut slot = last_oauth_outcome().lock().await;
    if slot
        .as_ref()
        .is_some_and(|outcome| outcome.server_id == server_id)
    {
        *slot = None;
    }
}

/// Peek without consuming — test-only (#3068 G1.3). Production callers use
/// `take_oauth_flow_last_outcome`, which consumes the outcome.
#[cfg(test)]
pub async fn peek_oauth_flow_last_outcome(server_id: &str) -> Option<OAuthFlowEndedPayload> {
    last_oauth_outcome()
        .lock()
        .await
        .as_ref()
        .filter(|outcome| outcome.server_id == server_id)
        .cloned()
}

/// Signal cancel for the in-progress flow for `server_id` (#3040).
/// Refused once the token store has begun — see `ActiveOAuthFlow::storing`
/// (#3040 G2.4).
pub async fn cancel_oauth_flow(server_id: &str) -> Result<(), String> {
    let mut slot = active_oauth_flow().lock().await;
    match slot.as_mut() {
        Some(flow) if flow.server_id == server_id => {
            if flow.storing {
                Err("The OAuth token is being stored; this authorization can no longer be cancelled".to_string())
            } else {
                flow.cancel.cancel();
                Ok(())
            }
        }
        Some(_) => Err("No matching OAuth authorization is in progress".to_string()),
        None => Err("No OAuth authorization is in progress".to_string()),
    }
}

/// Drop the single-flight slot when the wait ends (success, fail, or cancel).
pub async fn end_oauth_flow(server_id: &str) {
    let mut slot = active_oauth_flow().lock().await;
    if slot
        .as_ref()
        .is_some_and(|flow| flow.server_id == server_id)
    {
        *slot = None;
    }
}

/// True while a single-flight OAuth flow is held for `server_id` (#3040 G1.5:
/// the UI derives the "in progress" card state from the flow owner, so a
/// remounted card shows Cancel for a flow it did not start).
pub async fn is_oauth_flow_active(server_id: &str) -> bool {
    active_oauth_flow()
        .lock()
        .await
        .as_ref()
        .is_some_and(|flow| flow.server_id == server_id)
}

/// Complete an exchanged OAuth flow: a cancel that lands during the code
/// exchange must still prevent the token from being stored (#3040 G1.4), and
/// once the store has begun the flow can no longer be cancelled (#3040 G2.4).
/// The cancel check and the `storing` state change happen under the flow-slot
/// lock, so a concurrent `cancel_oauth_flow` is either observed here or
/// refused there — it can never slip in mid-store. `store_token` is the real
/// keychain write in production and a spy in tests.
pub async fn finish_oauth_flow<F, Fut>(
    server_id: &str,
    access_token: String,
    store_token: F,
) -> Result<(), String>
where
    F: FnOnce(String, String) -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let mut slot = active_oauth_flow().lock().await;
    match slot.as_mut() {
        Some(flow) if flow.server_id == server_id => {
            if flow.cancel.is_cancelled() {
                return Err(ERR_CANCELLED.to_string());
            }
            flow.storing = true;
        }
        // No live slot for this server: refuse instead of storing — the
        // plain-cancel fallback would bypass the storing guard above
        // (#3040 G3.3).
        _ => {
            return Err(
                "No active OAuth authorization for this server; refusing to store the token"
                    .to_string(),
            );
        }
    }
    drop(slot);
    store_token(server_id.to_string(), access_token).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn begin_oauth_flow_rejects_a_second_start() {
        let _guard = flow_test_lock().lock().await;
        let first = begin_oauth_flow("srv-a").await.expect("first start");
        assert!(is_oauth_flow_active("srv-a").await);
        assert!(!is_oauth_flow_active("srv-b").await);
        let second = begin_oauth_flow("srv-b").await;
        assert_eq!(second.unwrap_err(), ERR_IN_PROGRESS);
        first.cancel();
        end_oauth_flow("srv-a").await;
        assert!(!is_oauth_flow_active("srv-a").await);
        begin_oauth_flow("srv-b").await.expect("after end");
        end_oauth_flow("srv-b").await;
    }

    #[tokio::test]
    async fn last_outcome_survives_end_and_clears_on_next_begin() {
        let _guard = flow_test_lock().lock().await;
        let _ = begin_oauth_flow("srv-outcome").await.expect("begin");
        end_oauth_flow("srv-outcome").await;
        let ended = record_oauth_flow_outcome(
            "srv-outcome",
            &Err("AUTH_TIMEOUT: OAuth authorization timed out".to_string()),
        )
        .await;
        assert!(!ended.success);
        assert_eq!(
            peek_oauth_flow_last_outcome("srv-outcome").await,
            Some(ended.clone())
        );
        assert!(peek_oauth_flow_last_outcome("other").await.is_none());
        assert_eq!(
            take_oauth_flow_last_outcome("srv-outcome").await,
            Some(ended)
        );
        assert!(peek_oauth_flow_last_outcome("srv-outcome").await.is_none());

        let success = record_oauth_flow_outcome("srv-outcome", &Ok("ok".to_string())).await;
        assert!(success.success);
        clear_oauth_flow_last_outcome("srv-outcome").await;
        assert!(peek_oauth_flow_last_outcome("srv-outcome").await.is_none());

        let _ = begin_oauth_flow("srv-outcome").await.expect("next begin");
        let _ = record_oauth_flow_outcome("srv-outcome", &Ok("ok".to_string())).await;
        end_oauth_flow("srv-outcome").await;
        assert!(peek_oauth_flow_last_outcome("srv-outcome").await.is_some());
        let _ = begin_oauth_flow("srv-outcome")
            .await
            .expect("begin clears outcome");
        assert!(peek_oauth_flow_last_outcome("srv-outcome").await.is_none());
        end_oauth_flow("srv-outcome").await;
    }

    /// The production flow stores the token only through `finish_oauth_flow`,
    /// which refuses to store once the flow is cancelled (#3040 G1.4, G1.7).
    ///
    /// Uses a spy store instead of the OS keychain because the keychain tests
    /// in `mcp::keychain` are `#[ignore]`d in headless CI.
    #[tokio::test]
    async fn finish_oauth_flow_refuses_to_overwrite_stored_token_after_cancel() {
        let _guard = flow_test_lock().lock().await;

        let existing = std::sync::Arc::new(std::sync::Mutex::new("pre-existing-token".to_string()));
        let store_calls = std::sync::Arc::new(std::sync::Mutex::new(0usize));

        let _cancel = begin_oauth_flow("srv-token").await.expect("begin");
        cancel_oauth_flow("srv-token").await.expect("cancel");

        let store = {
            let existing = existing.clone();
            let store_calls = store_calls.clone();
            move |_sid: String, token: String| {
                let existing = existing.clone();
                let store_calls = store_calls.clone();
                async move {
                    *store_calls.lock().expect("calls lock") += 1;
                    *existing.lock().expect("token lock") = token;
                    Ok(())
                }
            }
        };

        let err = finish_oauth_flow("srv-token", "fresh-token".to_string(), store)
            .await
            .expect_err("cancelled flow must not store");
        assert_eq!(err, ERR_CANCELLED);
        assert_eq!(*store_calls.lock().expect("calls lock"), 0);
        assert_eq!(
            existing.lock().expect("token lock").as_str(),
            "pre-existing-token",
            "existing token must survive a cancelled flow"
        );
        end_oauth_flow("srv-token").await;
    }

    /// Once the token store has begun, `cancel_oauth_flow` is refused and the
    /// cancel token stays uncancelled (#3040 G2.4).
    #[tokio::test]
    async fn cancel_oauth_flow_is_refused_while_storing() {
        let _guard = flow_test_lock().lock().await;
        let cancel = begin_oauth_flow("srv-race").await.expect("begin");

        let store = {
            let cancel_check = cancel.clone();
            move |_sid: String, _token: String| async move {
                // Simulate the keychain write blocking: cancel arrives now and
                // must be refused, not raced.
                assert!(!cancel_check.is_cancelled());
                let err = cancel_oauth_flow("srv-race")
                    .await
                    .expect_err("cancel must be refused once storing began");
                assert!(err.contains("no longer"), "{err}");
                assert!(
                    !cancel_check.is_cancelled(),
                    "refused cancel must not cancel"
                );
                Ok(())
            }
        };

        finish_oauth_flow("srv-race", "fresh-token".to_string(), store)
            .await
            .expect("uncancelled flow stores");
        assert!(!cancel.is_cancelled());
        end_oauth_flow("srv-race").await;
    }

    #[tokio::test]
    async fn finish_oauth_flow_stores_token_when_not_cancelled() {
        let _guard = flow_test_lock().lock().await;

        let stored = std::sync::Arc::new(std::sync::Mutex::new(None::<String>));
        let _cancel = begin_oauth_flow("srv-ok").await.expect("begin");

        let store = {
            let stored = stored.clone();
            move |sid: String, token: String| {
                let stored = stored.clone();
                async move {
                    *stored.lock().expect("stored lock") = Some(format!("{sid}:{token}"));
                    Ok(())
                }
            }
        };

        finish_oauth_flow("srv-ok", "fresh-token".to_string(), store)
            .await
            .expect("uncancelled flow stores");
        assert_eq!(
            stored.lock().expect("stored lock").as_deref(),
            Some("srv-ok:fresh-token")
        );
        end_oauth_flow("srv-ok").await;
    }
}
