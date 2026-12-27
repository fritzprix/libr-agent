//! Injectable runtime effects for compaction persistence: the effect trait,
//! its production implementation, and the post-compaction resume spawn
//! (issue #3669 split of `persistence.rs`).

use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::types::CompactStatePhase;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Injectable runtime effects for compaction persistence so production uses
/// the injected dispatcher while tests can drive the real path without optional skip branches.
#[async_trait::async_trait]
pub(super) trait CompactPersistenceRuntime: Send + Sync {
    fn emit_compact_finished(
        &self,
        session_id: String,
        session_name: Option<String>,
        phase: CompactStatePhase,
        error: Option<String>,
    ) -> Result<(), String>;
    fn spawn_resume_completion(&self, session_id: &str, log_label: &'static str);
    async fn start_workflow_from_pending_queue(&self, session_id: &str) -> Result<(), String>;
}

pub(super) struct ProductionCompactPersistenceRuntime<'a> {
    pub session_repo: &'a Arc<dyn SessionRepository>,
    pub active_sessions: &'a Arc<RwLock<HashMap<String, AgentSession>>>,
    pub proxy_manager: &'a Arc<MCPServiceProxyManager>,
    pub events: &'a Arc<dyn AgentEventDispatcher>,
}

#[async_trait::async_trait]
impl CompactPersistenceRuntime for ProductionCompactPersistenceRuntime<'_> {
    fn emit_compact_finished(
        &self,
        session_id: String,
        session_name: Option<String>,
        phase: CompactStatePhase,
        error: Option<String>,
    ) -> Result<(), String> {
        self.events
            .emit_compact_finished(session_id, session_name, phase, error)
    }

    fn spawn_resume_completion(&self, session_id: &str, log_label: &'static str) {
        spawn_resume_completion(
            self.session_repo,
            self.active_sessions,
            self.proxy_manager,
            self.events,
            session_id,
            log_label,
        );
    }

    async fn start_workflow_from_pending_queue(&self, session_id: &str) -> Result<(), String> {
        crate::agent::workflow::compact_pending::start_workflow_from_pending_queue(
            self.session_repo,
            self.active_sessions,
            self.proxy_manager,
            self.events,
            session_id,
        )
        .await
    }
}

pub(in super::super) fn spawn_resume_completion(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    event_dispatcher: &Arc<dyn AgentEventDispatcher>,
    session_id: &str,
    log_label: &'static str,
) {
    let session_repo = session_repo.clone();
    let active_sessions = active_sessions.clone();
    let proxy_manager = proxy_manager.clone();
    let event_dispatcher = event_dispatcher.clone();
    let resume_session_id = session_id.to_string();

    tokio::spawn(async move {
        // Tier2Only (#3804): post-compaction resume is a fresh turn.
        if let Err(error) = crate::agent::llm::request_llm_completion_with_recovery(
            &session_repo,
            &active_sessions,
            &proxy_manager,
            event_dispatcher.as_ref(),
            resume_session_id.clone(),
            crate::agent::state::ClaimScope::Tier2Only,
        )
        .await
        {
            log::error!(
                "Failed to resume {} after compaction for session {}: {}",
                log_label,
                resume_session_id,
                error
            );
        }
    });
}
