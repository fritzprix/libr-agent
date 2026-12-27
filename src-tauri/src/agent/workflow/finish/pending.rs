//! Pending-event continuation used by the finish-window guards.

use super::WorkflowRestart;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::{AgentSession, ClaimScope};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub async fn session_has_pending_events(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> bool {
    let active = active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        return session.pending_events.read().await.count() > 0;
    }

    false
}

/// Whether a Tier 2 ("Next turn") prompt is waiting (#3804).
///
/// Used by the malformed-markup retry guard: a corrective retry only makes
/// sense when nothing else is queued that the finish continuation would
/// handle anyway. Tier 1 waiters do not block the retry.
pub async fn session_has_tier2_pending_events(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> bool {
    let active = active_sessions.read().await;
    if let Some(session) = active.get(session_id) {
        return session.pending_events.read().await.has_tier2();
    }

    false
}

/// Re-check `pending_events` immediately before transitioning to Idle.
///
/// Returns `true` when pending messages were found and a new LLM turn was
/// requested. Callers must skip the Idle transition in that case.
///
/// This is invoked twice on the success settlement path: once inside
/// [`settle_before_terminal_transition`] and again immediately before writing
/// `Idle`. Between those two scans another task can enqueue into
/// `pending_events` (the finish-window race). The second scan closes that
/// window without introducing a new terminal state machine.
pub async fn continue_workflow_if_pending_events(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    restart: &dyn WorkflowRestart,
    session_id: &str,
) -> Result<bool, String> {
    if !session_has_pending_events(active_sessions, session_id).await {
        return Ok(false);
    }

    log::info!(
        "Pending messages detected for session {} during workflow finish. Continuing workflow.",
        session_id
    );

    // The finishing workflow continues on this same session, so it may claim
    // every waiting tier (#3804) — Tier 1 waiters are exactly why it runs.
    restart
        .restart(
            session_repo,
            active_sessions,
            proxy_manager,
            dispatcher,
            session_id.to_string(),
            ClaimScope::All,
        )
        .await?;

    Ok(true)
}
