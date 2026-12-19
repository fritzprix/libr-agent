//! Request-boundary reconcile of a session's live MCP proxy (#3520).
//!
//! A session's persisted tool bindings and its live proxy can diverge: the
//! proxy may predate an override, a rebuild may have been interrupted, or the
//! database and the in-memory session metadata may disagree on resume. When
//! that happens the system prompt's service contexts and the collected tool
//! list describe the *old* toolset, so the model is told about tools it no
//! longer has.
//!
//! The check runs between `snapshot_session` and `build_system_prompt` so a
//! rebuild lands before either reads from the proxy. It compares the bindings
//! the snapshot resolved against the proxy's own record of what it was built
//! for — in-memory vectors only, no database read and no rebuild on the happy
//! path.

use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Rebuild the session's proxy when it does not match the snapshot's bindings.
///
/// Returns `Ok(false)` when the live proxy already matches (the common case),
/// `Ok(true)` after a successful rebuild, and an error when the rebuild fails —
/// `create_proxy` tears the old proxy down before rebuilding, so a failure here
/// means the session has no proxy at all and the turn cannot continue honestly.
pub(super) async fn reconcile_proxy_bindings(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    session_id: &str,
    agent_config: &crate::agent::AgentConfig,
) -> Result<bool, AgentRuntimeError> {
    let Some(proxy) = proxy_manager.get_proxy(session_id).await else {
        // No proxy at all is the workflow-start path's problem, not a
        // divergence between two live states.
        return Ok(false);
    };

    let mut desired_builtin = crate::agent::tools::extract_builtin_tool_ids(agent_config);
    desired_builtin.sort();
    desired_builtin.dedup();
    let mut desired_server_ids = agent_config.mcp_server_ids.clone();
    desired_server_ids.sort();
    desired_server_ids.dedup();

    let live_builtin = proxy.builtin_tool_ids();
    let live_server_ids = proxy.configured_mcp_server_ids().await;

    if desired_builtin == live_builtin && desired_server_ids == live_server_ids {
        return Ok(false);
    }

    log::warn!(
        "Session {} proxy bindings diverged from the session config (#3520): builtin {:?} -> {:?}, external ids {:?} -> {:?}. Rebuilding before this request.",
        session_id,
        live_builtin,
        desired_builtin,
        live_server_ids,
        desired_server_ids
    );

    // The prompt cache holds the old tool/service context. Drop it before
    // `build_system_prompt` reads it, and emit the session update so the UI
    // revalidates its tool list without a manual reload.
    {
        let sessions = active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            *session.cached_stable_prompt.write().await = None;
        }
    }

    // Rebuild from the SAME bindings the diff compared, so a difference between
    // the in-memory metadata and the stored row cannot make this fire forever.
    proxy_manager
        .create_proxy(
            session_id.to_string(),
            desired_builtin,
            desired_server_ids,
            crate::state::try_get_event_dispatcher(),
        )
        .await
        .map_err(|error| {
            AgentRuntimeError::new(
                AgentRuntimeErrorType::AiServiceError,
                format!(
                    "Could not rebuild this session's tools after they changed: {}",
                    error
                ),
            )
            .with_code("TOOL_PROXY_REBUILD_FAILED")
        })?;

    crate::agent::events::emit_resource_updated("session", "update", Some(session_id.to_string()));

    Ok(true)
}

#[cfg(test)]
#[path = "proxy_reconcile_tests.rs"]
mod tests;
