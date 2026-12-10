//! Issue #3210 — a session that was Busy at the last exit must get its
//! scheduled callback as a started workflow after app start.
//!
//! Before the fix, the first scheduler tick could resume (or otherwise load)
//! a session whose stored status was still the Busy crash marker before
//! startup recovery stored Paused. The injection guard deferred on that Busy
//! while nothing ran, so every later tick only queued one more message.
//!
//! These tests drive production entry points only:
//! `recover_sessions_with_dispatcher` (startup recovery) and
//! `execute_due_tasks_with_dispatcher` (scheduler tick).

use crate::common;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde_json::json;
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::events::{AgentEvent, AgentEventDispatcher};
use tauri_mcp_agent_lib::agent::lifecycle::recover_sessions_with_dispatcher;
use tauri_mcp_agent_lib::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionRuntimeState, PendingEventManager,
};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::MCPServiceProxyManager;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteAssistantRepository,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqlitePlaybookRepository,
    SqliteScheduledTaskRepository, SqliteSessionRepository, SqliteSettingsRepository,
};
use tauri_mcp_agent_lib::scheduled::runner::execute_due_tasks_with_dispatcher;
use tauri_mcp_agent_lib::scheduled::TASK_CATEGORY_SESSION;
use tauri_mcp_agent_lib::services::scheduled_task_service::{
    CreateScheduledTaskInput, ScheduledTaskService,
};
use tauri_mcp_agent_lib::{
    init_active_sessions, init_concurrency_gate, init_session_bus, set_assistant_repository,
    set_message_repository, set_pending_queue_repository, set_playbook_repository,
    set_scheduled_task_repository, set_session_repository, set_settings_repository,
};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

static TEST_GUARD: Mutex<()> = Mutex::const_new(());

const ASSISTANT_ID: &str = "busy-restart-test-assistant";

struct NoopDispatcher;

impl AgentEventDispatcher for NoopDispatcher {
    fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
        Ok(())
    }
}

struct Harness {
    session_repo: Arc<dyn SessionRepository>,
    scheduled_repo: SqliteScheduledTaskRepository,
    active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: Arc<MCPServiceProxyManager>,
    _temp_dir: tempfile::TempDir,
}

impl Harness {
    async fn new() -> Self {
        let _guard = TEST_GUARD.lock().await;

        let db = common::setup_test_db_with_migrations().await;
        common::seed_test_assistant(
            &db,
            ASSISTANT_ID,
            "Busy Restart Test Assistant",
            json!({"systemPrompt": "busy restart test"}),
        )
        .await;

        let session_repo = SqliteSessionRepository::new(db.clone());
        set_session_repository(session_repo.clone());
        set_message_repository(SqliteMessageRepository::new(db.clone()));
        set_playbook_repository(SqlitePlaybookRepository::new(db.clone()));
        set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        set_settings_repository(SqliteSettingsRepository::new(db.clone()));
        set_assistant_repository(SqliteAssistantRepository::new(db.clone()));
        set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));

        init_session_bus(SessionBus::new());
        // Zero active-agent permits: a started workflow "starts" (execution id
        // bumped, WorkflowStarted, status Queued) and then parks forever at
        // permit acquisition, so no real LLM request is ever made.
        init_concurrency_gate(ConcurrencyGate::new(
            1,
            0,
            DEFAULT_MAX_ACTIVE_PROCESSES,
            DEFAULT_MAX_SUSPENDED_PROCESSES,
        ));

        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        init_active_sessions(active_sessions.clone());

        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let session_workspace_manager = Arc::new(
            tauri_mcp_agent_lib::session::SessionManager::new_with_base_dir(
                temp_dir.path().join("session-root"),
            )
            .expect("session manager"),
        );
        let proxy_manager = Arc::new(MCPServiceProxyManager::new(
            Arc::new(db.clone()),
            session_workspace_manager,
        ));

        Self {
            session_repo: Arc::new(session_repo),
            scheduled_repo: SqliteScheduledTaskRepository::new(db),
            active_sessions,
            proxy_manager,
            _temp_dir: temp_dir,
        }
    }

    /// Insert a session into both the DB and memory — the state the
    /// pre-fix race left behind: stored status Busy, nothing running.
    async fn insert_busy_session(&self, session_id: &str) {
        let metadata = build_session_metadata(session_id, SessionStatus::Busy);
        self.session_repo
            .upsert_session(&metadata)
            .await
            .expect("session created");
        self.active_sessions.write().await.insert(
            session_id.to_string(),
            build_agent_session(session_id, SessionStatus::Busy),
        );
    }

    async fn create_due_task(&self, session_id: &str, name: &str, now_ms: i64) {
        ScheduledTaskService::create_scheduled_task(
            &self.scheduled_repo,
            CreateScheduledTaskInput {
                name: name.to_string(),
                task_category: TASK_CATEGORY_SESSION.to_string(),
                cron_expression: None,
                schedule_timezone: "local".to_string(),
                assistant_id: ASSISTANT_ID.to_string(),
                message: "scheduled wake".to_string(),
                execution_mode: ExecutionMode::Normal,
                created_by_session_id: Some(session_id.to_string()),
                session_id: Some(session_id.to_string()),
                workspace_override: None,
                reset_planning_state: false,
                next_run_at: Some(now_ms - 1000), // already due
            },
        )
        .await
        .expect("due SESSION callback created");
    }

    async fn in_memory_status(&self, session_id: &str) -> SessionStatus {
        self.active_sessions
            .read()
            .await
            .get(session_id)
            .expect("session in memory")
            .metadata
            .status
            .clone()
    }

    async fn stored_status(&self, session_id: &str) -> SessionStatus {
        self.session_repo
            .get_session(session_id)
            .await
            .expect("stored read")
            .expect("session stored")
            .status
    }
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Busy restart test".to_string()),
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
    }
}

fn build_agent_session(session_id: &str, status: SessionStatus) -> AgentSession {
    AgentSession {
        metadata: build_session_metadata(session_id, status),
        // Nothing runs this session — the crash-marker state #3210 repairs.
        is_running: false,
        active_permit: None,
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
        last_session_context_snapshot: Arc::new(RwLock::new(None)),
        session_context_turns_since_force_fresh: Arc::new(RwLock::new(0)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

/// Acceptance: a session with status Busy and no running workflow does not
/// block injection — the next scheduler callback starts a workflow, and the
/// session leaves Busy behind in memory and in the stored row.
#[tokio::test]
async fn scheduled_tick_starts_workflow_on_stale_busy_session() {
    let harness = Harness::new().await;
    let session_id = "scheduled-tick-stale-busy";
    harness.insert_busy_session(session_id).await;

    let now_ms = chrono::Utc::now().timestamp_millis();
    harness
        .create_due_task(session_id, "tick stale busy", now_ms)
        .await;

    let dispatcher = NoopDispatcher;
    execute_due_tasks_with_dispatcher(
        None,
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &dispatcher,
        now_ms,
    )
    .await
    .expect("scheduled tick must succeed");

    let execution = harness.proxy_manager.session_execution(session_id).await;
    assert!(
        execution > 0,
        "the callback must start a workflow on a stale Busy session, not defer forever"
    );
    let memory = harness.in_memory_status(session_id).await;
    assert_ne!(
        memory,
        SessionStatus::Busy,
        "Busy must not survive a tick that starts a workflow (in memory)"
    );
    assert_eq!(
        harness.stored_status(session_id).await,
        memory,
        "the stored status and the in-memory status must agree after the tick"
    );
}

/// Acceptance: startup recovery and a scheduler tick run at the same time on
/// a session stored as Busy; repeated runs must always start the callback
/// workflow regardless of which step wins the race.
#[tokio::test]
async fn recovery_and_scheduled_tick_concurrently_always_start_workflow() {
    let harness = Harness::new().await;
    let dispatcher = NoopDispatcher;

    for iteration in 0..8 {
        let session_id = format!("busy-restart-race-{iteration}");
        harness.insert_busy_session(&session_id).await;

        let now_ms = chrono::Utc::now().timestamp_millis();
        harness
            .create_due_task(&session_id, &format!("tick race {iteration}"), now_ms)
            .await;

        // The adversarial interleaving the issue describes: recovery and the
        // first tick in flight at the same time.
        let (recovery, tick) = tokio::join!(
            recover_sessions_with_dispatcher(
                &harness.session_repo,
                &harness.active_sessions,
                &dispatcher,
                Arc::new(ContextRegistry::new()),
            ),
            execute_due_tasks_with_dispatcher(
                None,
                &harness.session_repo,
                &harness.active_sessions,
                &harness.proxy_manager,
                &dispatcher,
                now_ms,
            ),
        );
        recovery.expect("startup recovery must succeed");
        tick.expect("scheduled tick must succeed");

        let execution = harness.proxy_manager.session_execution(&session_id).await;
        assert!(
            execution > 0,
            "iteration {iteration}: the callback must start a workflow no matter which step won"
        );
        assert_ne!(
            harness.in_memory_status(&session_id).await,
            SessionStatus::Busy,
            "iteration {iteration}: Busy must only mean a workflow is running"
        );
    }
}
