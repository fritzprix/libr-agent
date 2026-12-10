//! Issue #3131 G1.2/G1.3 — production-entry coverage for the per-session
//! workflow-execution ids: start a workflow, terminate it, fire a cron
//! occurrence through the scheduled runner, and assert that (a) a new
//! workflow starts, (b) a stale dispatch carrying the pre-terminate
//! execution id is rejected at dispatch, and (c) the runner's inject path
//! reports the started/deferred outcome with a reason.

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
use tauri_mcp_agent_lib::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::session_manager::{
    inject_messages_with_dispatcher, MessageInjectionDeferral, MessageInjectionOutcome,
};
use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionRuntimeState, PendingEventManager,
};
use tauri_mcp_agent_lib::agent::workflow::terminate_session_with_dispatcher;
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::mcp::MCPServiceProxyManager;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteAssistantRepository,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqlitePlaybookRepository,
    SqliteScheduledTaskRepository, SqliteSessionRepository, SqliteSettingsRepository,
};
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

/// Seeded in every harness DB; sessions reference it so lazy proxy creation
/// can resolve an `AgentConfig`.
const ASSISTANT_ID: &str = "terminate-cron-test-assistant";

struct Harness {
    db: sea_orm::DatabaseConnection,
    session_id: String,
    session_repo: Arc<dyn SessionRepository>,
    active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: Arc<MCPServiceProxyManager>,
    _temp_dir: tempfile::TempDir,
}

impl Harness {
    async fn inject_messages(
        &self,
        messages: Vec<Message>,
    ) -> Result<MessageInjectionOutcome, String> {
        let dispatcher = NoopDispatcher;
        inject_messages_with_dispatcher(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &dispatcher,
            self.session_id.clone(),
            messages,
        )
        .await
    }

    /// Session status held in memory (not the DB row).
    async fn in_memory_status(&self) -> SessionStatus {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .metadata
            .status
            .clone()
    }

    async fn workflow_execution(&self) -> u64 {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .workflow_execution
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn new(session_id: &str, status: SessionStatus) -> Self {
        let _guard = TEST_GUARD.lock().await;

        let db = common::setup_test_db_with_migrations().await;
        common::seed_test_assistant(
            &db,
            ASSISTANT_ID,
            "Terminate Cron Test Assistant",
            json!({"systemPrompt": "terminate cron test"}),
        )
        .await;

        let session_repo = SqliteSessionRepository::new(db.clone());
        let message_repo = SqliteMessageRepository::new(db.clone());
        set_session_repository(session_repo.clone());
        set_message_repository(message_repo.clone());
        set_playbook_repository(SqlitePlaybookRepository::new(db.clone()));
        set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        set_settings_repository(SqliteSettingsRepository::new(db.clone()));
        set_assistant_repository(SqliteAssistantRepository::new(db.clone()));
        set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));

        init_session_bus(SessionBus::new());
        // Zero active-agent permits: an injected workflow "starts" (execution
        // id bumped, WorkflowStarted, status Queued) and then parks forever at
        // permit acquisition, so the test never reaches a real LLM request and
        // stays fully deterministic.
        init_concurrency_gate(ConcurrencyGate::new(
            1,
            0,
            DEFAULT_MAX_ACTIVE_PROCESSES,
            DEFAULT_MAX_SUSPENDED_PROCESSES,
        ));

        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        init_active_sessions(active_sessions.clone());

        session_repo
            .upsert_session(&build_session_metadata(session_id, status.clone()))
            .await
            .expect("session created");
        active_sessions.write().await.insert(
            session_id.to_string(),
            build_agent_session(session_id, status),
        );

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
            db,
            session_id: session_id.to_string(),
            session_repo: Arc::new(session_repo),
            active_sessions,
            proxy_manager,
            _temp_dir: temp_dir,
        }
    }
}

fn user_message(session_id: &str, text: &str) -> Message {
    let now = chrono::Utc::now().timestamp_millis();
    Message {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        usage: None,
        prompt_tokens: None,
        attachments: None,
        tool_use: None,
        created_at: now,
        updated_at: now,
        source: None,
        error: None,
        metadata: None,
    }
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Terminate cron restart test".to_string()),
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
        // Not running: the scheduled SESSION callback checks `is_running`
        // for its busy guard.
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

/// G1.2: through production entry points only — start a workflow via
/// `inject_messages`, terminate it via `terminate_session_with_dispatcher`,
/// fire a due cron occurrence through `execute_due_tasks`, and assert that
/// a new workflow starts, while a stale dispatch carrying the pre-terminate
/// execution id is rejected (even though it ENTERS dispatch only after the
/// terminate) and the new execution's own dispatch passes.
#[tokio::test]
async fn start_terminate_cron_restart_and_stale_dispatch_rejected() {
    let session_id = "terminate-cron-restart";
    let harness = Harness::new(session_id, SessionStatus::Idle).await;

    // 1. Start a workflow through the production inject entry point.
    let outcome = harness
        .inject_messages(vec![user_message(session_id, "first")])
        .await
        .expect("inject must succeed");
    assert!(
        outcome.workflow_started,
        "an Idle session must start a workflow"
    );
    assert_eq!(outcome.deferred_reason, None);
    let e1 = harness.proxy_manager.session_execution(session_id).await;
    assert!(e1 > 0, "the started execution must have bumped the id");
    assert_eq!(
        harness.workflow_execution().await,
        e1,
        "the session must carry the id its execution started with"
    );
    assert_eq!(harness.in_memory_status().await, SessionStatus::Queued);

    // 2. Terminate through the production terminate entry point.
    let dispatcher = NoopDispatcher;
    terminate_session_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &dispatcher,
        session_id.to_string(),
    )
    .await
    .expect("terminate must succeed");
    let after_terminate = harness.proxy_manager.session_execution(session_id).await;
    assert!(
        after_terminate > e1,
        "terminate must invalidate the running execution"
    );

    // 3. The stale dispatch — carrying E1 and entering dispatch only now,
    //    AFTER the terminate — must be rejected and must not recreate the
    //    proxy (G1.1 acceptance carried into the production flow).
    let error = harness
        .proxy_manager
        .call_tool_with_execution(session_id, e1, "playbook__listPlaybooks", json!({}))
        .await
        .expect_err("a stale-carrying dispatch entering after terminate must be rejected");
    assert!(
        error.contains("terminated or restarted"),
        "unexpected rejection: {error}"
    );
    assert!(
        harness.proxy_manager.get_proxy(session_id).await.is_none(),
        "the rejected stale dispatch must not recreate the proxy"
    );

    // 4. Fire a due cron occurrence through the scheduled runner. The
    //    session is Idle again, so the runner must start a NEW workflow.
    let now_ms = chrono::Utc::now().timestamp_millis();
    let scheduled_repo = SqliteScheduledTaskRepository::new(harness.db.clone());
    ScheduledTaskService::create_scheduled_task(
        &scheduled_repo,
        CreateScheduledTaskInput {
            name: "cron restart".to_string(),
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

    tauri_mcp_agent_lib::scheduled::runner::execute_due_tasks_with_dispatcher(
        None,
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &dispatcher,
        now_ms,
    )
    .await
    .expect("scheduled tick must succeed");

    let e2 = harness.proxy_manager.session_execution(session_id).await;
    assert!(
        e2 > after_terminate,
        "the cron occurrence must start a new workflow execution (after_terminate={after_terminate}, e2={e2})"
    );
    assert_eq!(
        harness.workflow_execution().await,
        e2,
        "the new execution must record its id on the session"
    );
    assert_eq!(
        harness.in_memory_status().await,
        SessionStatus::Queued,
        "the new workflow must have started (Queued)"
    );

    // 5. A dispatch carrying the NEW execution id passes.
    harness
        .proxy_manager
        .call_tool_with_execution(session_id, e2, "playbook__listPlaybooks", json!({}))
        .await
        .expect("the live execution's dispatch must succeed");
}

/// G1.3: the inject path reports both branches with a reason — started for
/// an Idle session, and `Busy` deferral when the session is running.
#[tokio::test]
async fn inject_outcome_reports_started_and_busy_deferral() {
    // Started branch.
    let session_id = "inject-outcome-idle";
    let harness = Harness::new(session_id, SessionStatus::Idle).await;
    let outcome = harness
        .inject_messages(vec![user_message(session_id, "go")])
        .await
        .expect("inject must succeed");
    assert!(outcome.workflow_started);
    assert_eq!(outcome.deferred_reason, None);

    // Deferred branch: a Busy session whose workflow is actually running must
    // be deferred with the reason set. #3210: the status alone is no longer
    // enough — the guard defers only while `is_running` holds.
    let busy_session_id = "inject-outcome-busy";
    let busy_harness = Harness::new(busy_session_id, SessionStatus::Busy).await;
    busy_harness
        .active_sessions
        .write()
        .await
        .get_mut(busy_session_id)
        .expect("session in memory")
        .is_running = true;
    let outcome = busy_harness
        .inject_messages(vec![user_message(busy_session_id, "go")])
        .await
        .expect("inject must succeed");
    assert!(
        !outcome.workflow_started,
        "a running Busy session must not start"
    );
    assert_eq!(
        outcome.deferred_reason,
        Some(MessageInjectionDeferral::Busy),
        "the deferral must name the Busy guard"
    );

    // Repair branch (#3210): Busy with no running workflow is a stale crash
    // marker; the next injection must repair the state and start instead of
    // deferring forever.
    let stale_session_id = "inject-outcome-stale-busy";
    let stale_harness = Harness::new(stale_session_id, SessionStatus::Busy).await;
    let outcome = stale_harness
        .inject_messages(vec![user_message(stale_session_id, "go")])
        .await
        .expect("inject must succeed");
    assert!(
        outcome.workflow_started,
        "a stale Busy session (no running workflow) must repair and start"
    );
    assert_eq!(outcome.deferred_reason, None);
    assert_eq!(
        stale_harness.in_memory_status().await,
        SessionStatus::Queued,
        "the started workflow must have left Busy behind"
    );
}

/// G2.1: after a terminate, a frontend/UI tool entry on the Idle session
/// (`handle_llm_response` -> `enter_idle_tool_execution_with_dispatcher`)
/// begins a fresh workflow execution id and records it on the session, so its
/// tool dispatch succeeds while the pre-terminate execution id is still
/// rejected.
#[tokio::test]
async fn ui_tool_entry_after_terminate_starts_fresh_execution_and_rejects_stale_id() {
    let session_id = "terminate-ui-tool-entry";
    let harness = Harness::new(session_id, SessionStatus::Idle).await;
    let dispatcher = NoopDispatcher;

    // 1. Start an initial workflow execution (E1).
    let outcome = harness
        .inject_messages(vec![user_message(session_id, "first")])
        .await
        .expect("inject must succeed");
    assert!(outcome.workflow_started);
    let e1 = harness.proxy_manager.session_execution(session_id).await;
    assert_eq!(harness.workflow_execution().await, e1);

    // 2. Terminate the session.
    terminate_session_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &dispatcher,
        session_id.to_string(),
    )
    .await
    .expect("terminate must succeed");
    let after_terminate = harness.proxy_manager.session_execution(session_id).await;
    assert!(after_terminate > e1);
    assert_eq!(harness.in_memory_status().await, SessionStatus::Idle);

    // 3. A UI tool entry arrives on the Idle session (same path as
    //    `handle_llm_response` when `admission.should_mark_busy` is true).
    let e2 = tauri_mcp_agent_lib::agent::llm::response::enter_idle_tool_execution_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &dispatcher,
        session_id,
    )
    .await
    .expect("UI tool entry must succeed after terminate");
    assert!(
        e2 > after_terminate,
        "UI tool entry must begin a fresh execution id (after_terminate={after_terminate}, e2={e2})"
    );
    assert_eq!(
        harness.workflow_execution().await,
        e2,
        "session must record the new execution id for its tool batch"
    );
    assert_eq!(harness.in_memory_status().await, SessionStatus::Busy);

    // 4. The new execution's tool dispatch succeeds.
    harness
        .proxy_manager
        .call_tool_with_execution(session_id, e2, "playbook__listPlaybooks", json!({}))
        .await
        .expect("UI tool entry's fresh execution must dispatch successfully");

    // 5. A stale dispatch carrying the pre-terminate id E1 is still rejected.
    let error = harness
        .proxy_manager
        .call_tool_with_execution(session_id, e1, "playbook__listPlaybooks", json!({}))
        .await
        .expect_err("stale pre-terminate id must still be rejected");
    assert!(
        error.contains("terminated or restarted"),
        "unexpected rejection: {error}"
    );
}
