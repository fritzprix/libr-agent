use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::{AgentSession, ClaimScope};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// `scope` selects which waiting tiers the new turn may claim at start (#3804):
/// turn-completion paths use [`ClaimScope::Tier2Only`]; a workflow that
/// continues on the same session uses [`ClaimScope::All`].
pub async fn request_llm_completion_with_recovery(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
    scope: ClaimScope,
) -> Result<(), String> {
    // Per-provider LLM request permits are acquired inside the rust_executor
    // (`complete_once` / `run_compaction`) immediately before each HTTP call.
    // No session-level permit is needed here (#3482).
    match super::request::request_llm_completion(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id.clone(),
        scope,
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(error) => {
            let outcome = crate::agent::llm::handle_llm_error_with_outcome(
                session_repo,
                active_sessions,
                dispatcher,
                session_id,
                error.clone(),
            )
            .await?;
            crate::agent::llm::completion_result_from_error_handling_outcome(outcome, error)
        }
    }
}
