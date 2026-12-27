// Shared imports, dispatchers, restart stubs, harness, and builders for the
// workflow_settlement_durability_tests parts.
use crate::common;
pub use serde_json::json;
pub use std::collections::HashMap;
pub use std::future::Future;
pub use std::path::PathBuf;
pub use std::pin::Pin;
pub use std::sync::atomic::AtomicBool;
pub use std::sync::{Arc, Mutex};
pub use std::time::{Duration, Instant};

pub use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
pub use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
pub use tauri_mcp_agent_lib::agent::events::{
    AgentEvent, AgentEventDispatcher, WorkflowCompletionReason,
};
pub use tauri_mcp_agent_lib::agent::lifecycle::update_session_status_with_dispatcher;
pub use tauri_mcp_agent_lib::agent::llm::tool_execution::stop_turn_from_hook;
pub use tauri_mcp_agent_lib::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
pub use tauri_mcp_agent_lib::agent::pending_queue::claim_all_pending_messages;
pub use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
pub use tauri_mcp_agent_lib::agent::state::{
    AgentSession, ClaimScope, CompactionRuntimeState, PendingEvent, PendingEventManager,
    PendingToolExecution,
};
pub use tauri_mcp_agent_lib::agent::types::{ToolCall, ToolCallFunction};
pub use tauri_mcp_agent_lib::agent::workflow::{
    continue_workflow_if_pending_events, persist_terminal_assistant_sync,
    session_has_pending_events, settle_session_and_finalize_error_with_dispatcher,
    settle_session_and_go_idle_with_dispatcher, WorkflowRestart,
};
pub use tauri_mcp_agent_lib::agent::ExecutionMode;
pub use tauri_mcp_agent_lib::mcp::builtin::agent::utils::{
    fetch_session_messages_for_result, latest_session_output,
};
pub use tauri_mcp_agent_lib::mcp::service_proxy_manager::MCPServiceProxyManager;
pub use tauri_mcp_agent_lib::mcp::types::MCPContent;
pub use tauri_mcp_agent_lib::models::chat::Message;
pub use tauri_mcp_agent_lib::models::pending::PendingTier;
pub use tauri_mcp_agent_lib::repositories::{
    MessageRepository, PendingQueueRepository, SessionMetadata, SessionRepository, SessionStatus,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqlitePlaybookRepository,
    SqliteSessionRepository, SqliteSettingsRepository,
};
pub use tauri_mcp_agent_lib::server::wake::{verify_wake_token, wake_token_for};
pub use tauri_mcp_agent_lib::utils::session_id::StorageSessionId;
pub use tauri_mcp_agent_lib::{
    init_concurrency_gate, init_session_bus, set_pending_queue_repository, set_settings_repository,
    try_get_session_bus,
};
pub use tokio::sync::{Mutex as AsyncMutex, RwLock};
pub use tokio_util::sync::CancellationToken;

pub static TEST_GUARD: AsyncMutex<()> = AsyncMutex::const_new(());

/// Seeded in every harness DB; sessions reference it so lazy proxy creation
/// can resolve an `AgentConfig`.
pub const ASSISTANT_ID: &str = "settlement-test-assistant";

#[derive(Default)]
pub struct RecordingDispatcher {
    pub events: Mutex<Vec<AgentEvent>>,
}

impl RecordingDispatcher {
    pub fn agent_events(&self) -> Vec<AgentEvent> {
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
        _event: tauri_mcp_agent_lib::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: tauri_mcp_agent_lib::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
pub struct WorkflowEventFailingDispatcher {
    pub fail_workflow_events: bool,
    pub events: Mutex<Vec<AgentEvent>>,
}

impl WorkflowEventFailingDispatcher {
    pub fn agent_events(&self) -> Vec<AgentEvent> {
        self.events.lock().expect("event lock").clone()
    }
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
        _event: tauri_mcp_agent_lib::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: tauri_mcp_agent_lib::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Records whether the queued prompt was still in the pending queue when the
/// hook-stopped notice fired — proving the notice precedes the restart that
/// claims it (#3004 G5.2). `emit_agent_event` is synchronous, so the probe
/// snapshots the queue with `try_read`; settlement holds no session lock at
/// the notice point, so the snapshot succeeds on this path.
pub struct NoticeOrderProbeDispatcher {
    pub events: Mutex<Vec<AgentEvent>>,
    pub active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    pub session_id: String,
    pub pending_at_notice: Mutex<Option<bool>>,
}

impl NoticeOrderProbeDispatcher {
    pub fn agent_events(&self) -> Vec<AgentEvent> {
        self.events.lock().expect("event lock").clone()
    }
}

impl AgentEventDispatcher for NoticeOrderProbeDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        if matches!(
            event,
            AgentEvent::WorkflowCompleted {
                reason: WorkflowCompletionReason::HookStopped,
                ..
            }
        ) {
            if let Ok(sessions) = self.active_sessions.try_read() {
                let pending = sessions
                    .get(&self.session_id)
                    .and_then(|session| session.pending_events.try_read().ok())
                    .map(|events| events.count() > 0);
                *self.pending_at_notice.lock().expect("probe lock") = pending;
            }
        }
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }

    fn emit_compact_state(
        &self,
        _event: tauri_mcp_agent_lib::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: tauri_mcp_agent_lib::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// Restart stub for settlement tests that do restart: drains the pending queue
/// and marks the session `Busy` through the recording dispatcher, so the
/// completion path is never driven through the mock `AppHandle` cast
/// (#3028 G2.1/G2.2). It also asserts that the restart targets the session the
/// settlement just finished.
pub struct PendingDrainRestart {
    pub sessions: Arc<tokio::sync::RwLock<HashMap<String, AgentSession>>>,
    pub session_repo: Arc<dyn SessionRepository>,
    pub dispatcher: Arc<RecordingDispatcher>,
    pub expected_session: String,
}

impl WorkflowRestart for PendingDrainRestart {
    fn restart<'a>(
        &'a self,
        _session_repo: &'a Arc<dyn SessionRepository>,
        _active_sessions: &'a Arc<tokio::sync::RwLock<HashMap<String, AgentSession>>>,
        _proxy_manager: &'a Arc<MCPServiceProxyManager>,
        _dispatcher: &'a dyn AgentEventDispatcher,
        session_id: String,
        scope: ClaimScope,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        assert_eq!(
            session_id, self.expected_session,
            "settlement must request the restart for the session it just settled"
        );
        let sessions = Arc::clone(&self.sessions);
        let session_repo = Arc::clone(&self.session_repo);
        let dispatcher = Arc::clone(&self.dispatcher);
        Box::pin(async move {
            claim_all_pending_messages(&sessions, dispatcher.as_ref(), &session_id, scope).await?;
            update_session_status_with_dispatcher(
                &session_repo,
                &sessions,
                dispatcher.as_ref(),
                &session_id,
                SessionStatus::Busy,
            )
            .await
        })
    }
}

/// Restart stub for a settlement that must not restart the workflow: any
/// restart request panics, so a stray pending event cannot pass unnoticed.
pub struct NeverRestart;

impl WorkflowRestart for NeverRestart {
    fn restart<'a>(
        &'a self,
        _session_repo: &'a Arc<dyn SessionRepository>,
        _active_sessions: &'a Arc<tokio::sync::RwLock<HashMap<String, AgentSession>>>,
        _proxy_manager: &'a Arc<MCPServiceProxyManager>,
        _dispatcher: &'a dyn AgentEventDispatcher,
        _session_id: String,
        _scope: ClaimScope,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        panic!("this settlement must not restart the workflow")
    }
}

pub struct SettlementHarness {
    pub session_id: String,
    pub session_repo: Arc<dyn SessionRepository>,
    pub message_repo: SqliteMessageRepository,
    pub pending_queue_repo: SqlitePendingQueueRepository,
    pub active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    pub proxy_manager: Arc<MCPServiceProxyManager>,
    pub dispatcher: Arc<RecordingDispatcher>,
}

impl SettlementHarness {
    pub async fn new(session_id: &str, status: SessionStatus) -> Self {
        let _guard = TEST_GUARD.lock().await;

        let db = common::setup_test_db_with_migrations().await;

        // Proxy creation (`MCPServiceProxy::builder(...).build()`) resolves the
        // session's assistant config, so every harness session carries this
        // seeded assistant.
        common::seed_test_assistant(
            &db,
            ASSISTANT_ID,
            "Settlement Test Assistant",
            json!({"systemPrompt": "settlement test"}),
        )
        .await;

        init_session_bus(SessionBus::new());
        init_concurrency_gate(ConcurrencyGate::new(
            DEFAULT_MAX_ACTIVE_PROCESSES,
            DEFAULT_MAX_SUSPENDED_PROCESSES,
        ));
        set_settings_repository(SqliteSettingsRepository::new(db.clone()));

        let message_repo = SqliteMessageRepository::new(db.clone());
        let sqlite_session_repo = SqliteSessionRepository::new(db.clone());

        tauri_mcp_agent_lib::set_message_repository(SqliteMessageRepository::new(db.clone()));
        tauri_mcp_agent_lib::set_session_repository(sqlite_session_repo.clone());
        // Builtin servers read their repositories at tool-call time (e.g. the
        // `playbook__listPlaybooks` idle-session probe below).
        tauri_mcp_agent_lib::set_playbook_repository(SqlitePlaybookRepository::new(db.clone()));
        // The pending-queue claim path (promoting a queued prompt into the next
        // turn) reads this global repository at claim time.
        let pending_queue_repo = SqlitePendingQueueRepository::new(db.clone());
        set_pending_queue_repository(pending_queue_repo.clone());

        let session_repo = Arc::new(sqlite_session_repo.clone()) as Arc<dyn SessionRepository>;
        session_repo
            .upsert_session(&build_session_metadata(session_id, status.clone()))
            .await
            .expect("session created");

        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        let session = build_agent_session(session_id, status);
        active_sessions
            .write()
            .await
            .insert(session_id.to_string(), session);

        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let session_workspace_manager = Arc::new(
            tauri_mcp_agent_lib::session::SessionManager::new_with_base_dir(
                temp_dir.path().join("session-root"),
            )
            .expect("session manager"),
        );
        let proxy_manager = Arc::new(MCPServiceProxyManager::new(
            Arc::new(db),
            session_workspace_manager,
        ));

        Self {
            session_id: session_id.to_string(),
            session_repo,
            message_repo,
            pending_queue_repo,
            active_sessions,
            proxy_manager,
            dispatcher: Arc::new(RecordingDispatcher::default()),
        }
    }

    /// Restart stub for settlement tests: drains pending work through the
    /// recording dispatcher and marks the session `Busy`, never touching
    /// `AppHandle` (#3028 / #3004 owner decision). The stub asserts that the
    /// restart targets this harness's session.
    pub fn restart_stub(&self) -> PendingDrainRestart {
        PendingDrainRestart {
            sessions: Arc::clone(&self.active_sessions),
            session_repo: Arc::clone(&self.session_repo),
            dispatcher: Arc::clone(&self.dispatcher),
            expected_session: self.session_id.clone(),
        }
    }

    pub async fn session_status(&self) -> SessionStatus {
        self.session_repo
            .get_session(&self.session_id)
            .await
            .expect("session load")
            .expect("session exists")
            .status
    }

    pub async fn in_memory_status(&self) -> SessionStatus {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .metadata
            .status
            .clone()
    }

    pub async fn push_assistant_to_cache(&self, message: Message) {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .messages
            .write()
            .await
            .push(message);
    }

    pub async fn queue_pending_message(&self, message_id: &str) {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .pending_events
            .write()
            .await
            .add(PendingEvent::Message {
                id: message_id.to_string(),
                tier: PendingTier::Idle,
            });
    }
}

pub fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Settlement durability test".to_string()),
        status,
        model: "gpt-4".to_string(),
        provider: "openai".to_string(),
        assistant_id: Some(ASSISTANT_ID.to_string()),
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
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

pub fn build_agent_session(session_id: &str, status: SessionStatus) -> AgentSession {
    AgentSession {
        metadata: build_session_metadata(session_id, status),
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
        last_synced_at: Arc::new(RwLock::new(None)),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
        pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: tauri_mcp_agent_lib::agent::state::new_user_prompt_slot(),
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

pub fn build_assistant_message(session_id: &str, id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "assistant".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: chrono::Utc::now().timestamp_millis(),
        updated_at: chrono::Utc::now().timestamp_millis(),
        source: None,
        error: None,
        metadata: None,
    }
}
