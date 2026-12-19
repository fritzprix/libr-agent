//! Shared test doubles and session builders for the workflow `finish` tests
//! (#3678), extracted verbatim from the former `tests.rs`:
//!
//! - `WorkflowEventFailingDispatcher` — fails WorkflowCompleted/WorkflowError
//!   emission (#3071 G1.1).
//! - `RecordingDispatcher` — records emitted events for assertions.
//! - `StatusWriteFailingRepository` — `SessionRepository` double whose status
//!   writes always fail (#3071 G2.1).
//! - `seed_in_memory_session` / `build_session` — shared setup helpers.

use super::*;
use crate::agent::context::registry::ContextRegistry;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::types::SessionLastError;
use crate::agent::state::{CompactionRuntimeState, PendingEventManager};
use crate::repositories::{
    DbError, InMemorySessionRepository, SessionListCursor, SessionListPage, SessionMetadata,
    SessionRepository, SessionStatus,
};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct WorkflowEventFailingDispatcher {
    pub(super) fail_workflow_events: bool,
    pub(super) events: Mutex<Vec<AgentEvent>>,
}

impl AgentEventDispatcher for WorkflowEventFailingDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        if self.fail_workflow_events
            && matches!(
                event,
                AgentEvent::WorkflowCompleted { .. } | AgentEvent::WorkflowError { .. }
            )
        {
            return Err("event emission failed".to_string());
        }
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }

    fn emit_compact_state(
        &self,
        _event: crate::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: crate::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

pub(super) async fn seed_in_memory_session(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    status: SessionStatus,
) {
    let metadata = SessionMetadata {
        id: session_id.to_string(),
        name: None,
        status: status.clone(),
        model: "gpt-5.4".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 1,
        updated_at: 1,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: crate::execution_mode::ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    };
    session_repo
        .upsert_session(&metadata)
        .await
        .expect("session upsert");
    active_sessions
        .write()
        .await
        .insert(session_id.to_string(), build_session(session_id));
}

#[derive(Default)]
pub(super) struct RecordingDispatcher {
    events: Mutex<Vec<AgentEvent>>,
}

impl RecordingDispatcher {
    pub(super) fn agent_events(&self) -> Vec<AgentEvent> {
        self.events.lock().expect("event lock").clone()
    }
}

impl AgentEventDispatcher for RecordingDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }

    fn emit_compact_state(
        &self,
        _event: crate::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: crate::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// `SessionRepository` double that always fails status writes (#3071
/// G2.1) while delegating everything else to an in-memory store.
pub(super) struct StatusWriteFailingRepository {
    inner: InMemorySessionRepository,
}

impl StatusWriteFailingRepository {
    pub(super) fn new() -> Self {
        Self {
            inner: InMemorySessionRepository::new(),
        }
    }
}

#[async_trait::async_trait]
impl SessionRepository for StatusWriteFailingRepository {
    async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError> {
        self.inner.upsert_session(session).await
    }

    async fn get_session(&self, session_id: &str) -> Result<Option<SessionMetadata>, DbError> {
        self.inner.get_session(session_id).await
    }

    async fn update_status(
        &self,
        _session_id: &str,
        _status: SessionStatus,
        _reason: Option<&str>,
    ) -> Result<(), DbError> {
        Err(DbError::TransactionFailed(
            "test double: status write always fails".to_string(),
        ))
    }

    async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError> {
        self.inner.set_last_error(session_id, value).await
    }

    async fn get_last_error(&self, session_id: &str) -> Result<Option<SessionLastError>, DbError> {
        self.inner.get_last_error(session_id).await
    }

    async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&crate::agent::events::PreflightTokenMetrics>,
    ) -> Result<(), DbError> {
        self.inner
            .set_last_preflight_token_metrics(session_id, value)
            .await
    }

    async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<crate::agent::events::PreflightTokenMetrics>, DbError> {
        self.inner
            .get_last_preflight_token_metrics(session_id)
            .await
    }

    async fn update_session_config(
        &self,
        session_id: &str,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<(), DbError> {
        self.inner
            .update_session_config(session_id, model, provider)
            .await
    }

    async fn update_assistant_id(
        &self,
        session_id: &str,
        assistant_id: Option<String>,
    ) -> Result<(), DbError> {
        self.inner
            .update_assistant_id(session_id, assistant_id)
            .await
    }

    async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError> {
        self.inner.update_name(session_id, name).await
    }

    async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        self.inner.get_all_sessions().await
    }

    async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError> {
        self.inner.get_all_session_ids().await
    }

    async fn list_sessions(
        &self,
        cursor: Option<SessionListCursor>,
        limit: u64,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<SessionListPage, DbError> {
        self.inner
            .list_sessions(
                cursor,
                limit,
                search,
                bookmarked_only,
                status,
                scheduled_only,
            )
            .await
    }

    async fn count_sessions(
        &self,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<u64, DbError> {
        self.inner
            .count_sessions(search, bookmarked_only, status, scheduled_only)
            .await
    }

    async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        self.inner.list_attention_sessions().await
    }

    async fn get_child_session_ids(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        self.inner.get_child_session_ids(parent_session_id).await
    }

    async fn get_child_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError> {
        self.inner.get_child_sessions(parent_session_id).await
    }

    async fn get_sessions_by_org_id(&self, org_id: &str) -> Result<Vec<SessionMetadata>, DbError> {
        self.inner.get_sessions_by_org_id(org_id).await
    }

    async fn delete_session(&self, session_id: &str) -> Result<(), DbError> {
        self.inner.delete_session(session_id).await
    }

    async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError> {
        self.inner.orphan_and_delete_session(session_id).await
    }

    async fn toggle_bookmark(&self, session_id: &str, bookmarked: bool) -> Result<(), DbError> {
        self.inner.toggle_bookmark(session_id, bookmarked).await
    }

    async fn update_execution_mode(
        &self,
        session_id: &str,
        mode: crate::execution_mode::ExecutionMode,
    ) -> Result<(), DbError> {
        self.inner.update_execution_mode(session_id, mode).await
    }

    async fn update_workspace_override(
        &self,
        session_id: &str,
        override_path: Option<String>,
    ) -> Result<(), DbError> {
        self.inner
            .update_workspace_override(session_id, override_path)
            .await
    }

    async fn update_session_tool_override(
        &self,
        session_id: &str,
        override_config: Option<&crate::repositories::SessionToolOverride>,
    ) -> Result<(), DbError> {
        self.inner
            .update_session_tool_override(session_id, override_config)
            .await
    }

    async fn update_org_identity(
        &self,
        session_id: &str,
        org_id: Option<String>,
        org_name: Option<String>,
        org_root_session_id: Option<String>,
    ) -> Result<(), DbError> {
        self.inner
            .update_org_identity(session_id, org_id, org_name, org_root_session_id)
            .await
    }

    async fn update_last_viewed_at(
        &self,
        session_id: &str,
        last_viewed_at: i64,
    ) -> Result<(), DbError> {
        self.inner
            .update_last_viewed_at(session_id, last_viewed_at)
            .await
    }

    async fn update_attention(
        &self,
        session_id: &str,
        last_attention_at: i64,
        reason: crate::repositories::session_repository::SessionAttentionReason,
    ) -> Result<(), DbError> {
        self.inner
            .update_attention(session_id, last_attention_at, reason)
            .await
    }

    async fn clear_attention(
        &self,
        session_id: &str,
        reason: crate::repositories::session_repository::SessionAttentionReason,
    ) -> Result<(), DbError> {
        self.inner.clear_attention(session_id, reason).await
    }
}

pub(super) fn build_session(session_id: &str) -> AgentSession {
    let now = chrono::Utc::now().timestamp_millis();
    AgentSession {
        metadata: SessionMetadata {
            id: session_id.to_string(),
            name: None,
            status: SessionStatus::Busy,
            model: "gpt-5.4".to_string(),
            provider: "openai".to_string(),
            assistant_id: None,
            parent_session_id: None,
            lineage_id: None,
            depth: None,
            max_depth: None,
            max_fanout: None,
            org_id: None,
            org_name: None,
            org_root_session_id: None,
            created_at: now,
            updated_at: now,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: crate::execution_mode::ExecutionMode::Normal,
            workspace_override: None,
            workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
        },
        is_running: true,
        waiting_for_slot: false,
        provider_llm_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(Vec::new())),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(Some(SystemTime::now()))),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
        pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: crate::agent::state::new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: CompactionRuntimeState::new(),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        session_context_epoch: Arc::new(RwLock::new(None)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}
