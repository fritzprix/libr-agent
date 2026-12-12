use crate::common;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use tauri_mcp_agent_lib::agent::compact_recovery::{
    handle_compact_error_state, handle_compact_error_state_with_raw_output,
};
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_AGENTS, DEFAULT_MAX_ACTIVE_PROCESSES,
    DEFAULT_MAX_SUSPENDED_AGENTS, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::events::{AgentEvent, AgentEventDispatcher};
use tauri_mcp_agent_lib::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorType, CompactRequest, CompactStateEvent, CompactStatePhase,
};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::session_manager::{
    handle_compact_error_with_dispatcher, should_retry_budget_related_blocking_compaction,
};
use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionKind, CompactionPhase, CompactionRecoveryPhase, InFlightCompaction,
    PendingEventManager,
};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::repositories::{
    InMemorySessionRepository, SessionMetadata, SessionRepository, SessionStatus,
};
use tauri_mcp_agent_lib::{init_concurrency_gate, init_session_bus};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct RecordingDispatcher {
    compact_states: Mutex<Vec<CompactStateEvent>>,
    agent_events: Mutex<Vec<AgentEvent>>,
}

impl RecordingDispatcher {
    fn compact_states(&self) -> Vec<CompactStateEvent> {
        self.compact_states
            .lock()
            .expect("compact state lock poisoned")
            .clone()
    }

    fn agent_events(&self) -> Vec<AgentEvent> {
        self.agent_events
            .lock()
            .expect("agent event lock poisoned")
            .clone()
    }
}

impl AgentEventDispatcher for RecordingDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        self.agent_events
            .lock()
            .expect("agent event lock poisoned")
            .push(event);
        Ok(())
    }

    fn emit_compact_state(&self, event: CompactStateEvent) -> Result<(), String> {
        self.compact_states
            .lock()
            .expect("compact state lock poisoned")
            .push(event);
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: tauri_mcp_agent_lib::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

fn init_runtime_primitives() {
    init_session_bus(SessionBus::new());
    init_concurrency_gate(ConcurrencyGate::new(
        DEFAULT_MAX_ACTIVE_AGENTS,
        DEFAULT_MAX_SUSPENDED_AGENTS,
        DEFAULT_MAX_ACTIVE_PROCESSES,
        DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Compact recovery".to_string()),
        status,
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

fn build_agent_session(
    metadata: SessionMetadata,
    awaiting_compact_completion: bool,
) -> AgentSession {
    let kind = if awaiting_compact_completion {
        CompactionKind::Preflight
    } else {
        CompactionKind::Manual
    };
    AgentSession {
        metadata,
        is_running: true,
        active_permit: None,
        waiting_for_slot: false,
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
        pending_user_prompt: tauri_mcp_agent_lib::agent::state::new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: tauri_mcp_agent_lib::agent::state::CompactionRuntimeState::with_test_state(
            CompactionPhase::InFlight(InFlightCompaction {
                kind,
                current_tail_id: Some("tail-before-error".to_string()),
                started_at_ms: 1234,
            }),
            Some("tail-before-error".to_string()),
        ),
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

#[tokio::test]
async fn preflight_compact_failure_transitions_workflow_to_error() {
    init_runtime_primitives();

    let session_id = "compact-error-awaiting";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        build_agent_session(metadata.clone(), true),
    )])));
    let dispatcher = RecordingDispatcher::default();
    let error = AgentRuntimeError::new(AgentRuntimeErrorType::RateLimitError, "LLM rate limit hit");

    handle_compact_error_state(
        &session_repo,
        &active_sessions,
        &dispatcher,
        session_id.to_string(),
        error.clone(),
    )
    .await
    .expect("compact error handling should succeed");

    let persisted = repo
        .get_session(session_id)
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(persisted.status, SessionStatus::Error);

    let active = active_sessions.read().await;
    let session = active.get(session_id).expect("active session should exist");
    assert_eq!(session.metadata.status, SessionStatus::Error);
    let snapshot = session.compaction.snapshot().await;
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    assert_eq!(snapshot.last_compacted_tail_id, None);
    drop(active);

    let compact_states = dispatcher.compact_states();
    assert_eq!(compact_states.len(), 1);
    let compact_state = &compact_states[0];
    assert_eq!(compact_state.session_id, session_id);
    assert_eq!(
        compact_state.session_name.as_deref(),
        Some("Compact recovery")
    );
    assert!(!compact_state.compacting);
    assert!(matches!(&compact_state.phase, CompactStatePhase::Failed));
    assert_eq!(
        compact_state.error.as_deref(),
        Some(error.display_message.as_str())
    );

    let agent_events = dispatcher.agent_events();
    assert_eq!(agent_events.len(), 2);
    assert!(matches!(
        &agent_events[0],
        AgentEvent::StatusChanged {
            session_id: emitted_session_id,
            status: SessionStatus::Error,
            ..
        } if emitted_session_id == session_id
    ));
    assert!(matches!(
        &agent_events[1],
        AgentEvent::WorkflowError {
            session_id: emitted_session_id,
            error: emitted_error,
        } if emitted_session_id == session_id && emitted_error.display_message == error.display_message
    ));
}

async fn build_compaction_handler_proxy_manager() -> (
    tempfile::TempDir,
    Arc<tauri_mcp_agent_lib::mcp::MCPServiceProxyManager>,
) {
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let session_workspace_manager = Arc::new(
        tauri_mcp_agent_lib::session::SessionManager::new_with_base_dir(
            temp_dir.path().join("session-root"),
        )
        .expect("session manager"),
    );
    let db = common::setup_test_db_with_migrations().await;
    let proxy_manager = Arc::new(tauri_mcp_agent_lib::mcp::MCPServiceProxyManager::new(
        Arc::new(db),
        session_workspace_manager,
    ));
    (temp_dir, proxy_manager)
}

fn build_compact_request(session_id: &str) -> CompactRequest {
    CompactRequest {
        session_id: session_id.to_string(),
        session_name: "Compact recovery".to_string(),
        messages: Vec::new(),
        to_id: "tail-before-error".to_string(),
        compacted_delta_count: 1,
        parent_request: None,
        resume_completion_after_compact: true,
    }
}

/// #3378: a blocking (preflight) compaction that fails with a transient or
/// fatal, non-budget provider error must fail the turn with the provider
/// message instead of storing a hard-fallback summary over the untouched
/// compact context.
async fn assert_blocking_non_budget_error_skips_hard_fallback(
    session_id: &str,
    error: AgentRuntimeError,
) {
    init_runtime_primitives();

    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let session = build_agent_session(metadata.clone(), true);
    // S1.1: pre-store a sentinel compact context so the assertions below prove
    // the stored context survives the error unchanged — a hard-fallback summary
    // stored over it would replace this record.
    let sentinel_id = "pre-existing-compact-context";
    {
        let mut stored = session.compact_context.write().await;
        *stored = Some(
            tauri_mcp_agent_lib::repositories::compact_context_repository::CompactContextRecord {
                id: sentinel_id.to_string(),
                session_id: session_id.to_string(),
                to_id: "tail-pre-existing".to_string(),
                condensed_count: Some(3),
                summary: "pre-existing compact summary sentinel".to_string(),
                created_at: 1234,
            },
        );
    }
    // The stored request is what the hard-fallback branch consumes; keeping it
    // proves the budget gate — not a missing request — skipped the fallback.
    session
        .compaction
        .set_current_request(build_compact_request(session_id))
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        session,
    )])));
    let recorder = Arc::new(RecordingDispatcher::default());
    let dispatcher: Arc<dyn AgentEventDispatcher> = recorder.clone();
    let (_temp_dir, proxy_manager) = build_compaction_handler_proxy_manager().await;

    handle_compact_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        session_id.to_string(),
        error.clone(),
        None,
    )
    .await
    .expect("compact error handling should succeed");

    let persisted = repo
        .get_session(session_id)
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(persisted.status, SessionStatus::Error);

    let (status, snapshot, compaction, compact_context) = {
        let active = active_sessions.read().await;
        let session = active.get(session_id).expect("active session should exist");
        let status = session.metadata.status.clone();
        let snapshot = session.compaction.snapshot().await;
        let compaction = session.compaction.clone();
        let compact_context = session.compact_context.read().await.clone();
        (status, snapshot, compaction, compact_context)
    };
    assert_eq!(status, SessionStatus::Error);
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    // The pre-existing compact context survived unchanged: no hard-fallback
    // summary was stored over it.
    let stored_record =
        compact_context.expect("pre-existing compact context should survive the error");
    assert_eq!(stored_record.id, sentinel_id);
    let telemetry = compaction.telemetry_events().await;
    assert!(
        telemetry.iter().all(|event| !matches!(
            event.phase,
            tauri_mcp_agent_lib::agent::compaction_telemetry::CompactionTelemetryPhase::HardFallback
        )),
        "hard-fallback telemetry must not be recorded for non-budget errors"
    );

    let compact_states = recorder.compact_states();
    assert_eq!(compact_states.len(), 1);
    let compact_state = &compact_states[0];
    assert!(matches!(&compact_state.phase, CompactStatePhase::Failed));
    assert_eq!(
        compact_state.error.as_deref(),
        Some(error.display_message.as_str())
    );

    let agent_events = recorder.agent_events();
    assert!(agent_events.iter().any(|event| matches!(
        event,
        AgentEvent::WorkflowError { session_id: emitted_session_id, error: emitted_error }
            if emitted_session_id == session_id && emitted_error.display_message == error.display_message
    )));
}

#[tokio::test]
async fn preflight_network_error_fails_turn_without_hard_fallback() {
    assert_blocking_non_budget_error_skips_hard_fallback(
        "compact-error-network",
        AgentRuntimeError::new(
            AgentRuntimeErrorType::NetworkError,
            "connection reset by peer during compact summary",
        ),
    )
    .await;
}

#[tokio::test]
async fn preflight_fatal_provider_errors_fail_turn_without_hard_fallback() {
    assert_blocking_non_budget_error_skips_hard_fallback(
        "compact-error-auth",
        AgentRuntimeError::new(
            AgentRuntimeErrorType::AuthenticationError,
            "invalid API key (401)",
        ),
    )
    .await;
    assert_blocking_non_budget_error_skips_hard_fallback(
        "compact-error-spending-cap",
        AgentRuntimeError::new(
            AgentRuntimeErrorType::RateLimitError,
            "monthly spending cap reached",
        ),
    )
    .await;
}

#[tokio::test]
async fn preflight_executor_stream_error_fails_turn_without_hard_fallback() {
    assert_blocking_non_budget_error_skips_hard_fallback(
        "compact-error-stream",
        AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            "executor stream terminated unexpectedly",
        )
        .with_code("RUST_EXECUTOR_STREAM"),
    )
    .await;
}

#[tokio::test]
async fn degraded_tools_budget_error_still_stores_hard_fallback() {
    let session_id = "compact-error-degraded-hard-fallback";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let session = build_agent_session(metadata.clone(), true);
    session
        .compaction
        .set_recovery_progress(CompactionRecoveryPhase::DegradedTools, 0)
        .await;
    session
        .compaction
        .set_current_request(build_compact_request(session_id))
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        session,
    )])));
    let recorder = Arc::new(RecordingDispatcher::default());
    let dispatcher: Arc<dyn AgentEventDispatcher> = recorder.clone();
    let (_temp_dir, proxy_manager) = build_compaction_handler_proxy_manager().await;

    // Hard-fallback persistence stores its summary through the global
    // compact-context repository (save_compact_context). Register it only
    // after every test-DB helper: build_compaction_handler_proxy_manager()
    // calls common::setup_test_db_with_migrations(), which runs reset_state()
    // and wipes the global repositories — a set done earlier would be dropped
    // and the hard-fallback save would panic with "Compact context repository
    // not initialized".
    let db = common::setup_test_db_with_migrations().await;
    // The hard-fallback summary lands in `compact_contexts`, whose
    // `session_id` carries a foreign key to `sessions` (migration
    // m20260307_000015) and the test DB enforces FKs. Production always has
    // the session row before compaction runs, so seed it here — the
    // in-memory repository above does not satisfy the foreign key.
    tauri_mcp_agent_lib::repositories::SqliteSessionRepository::new(db.clone())
        .upsert_session(&metadata)
        .await
        .expect("seeding the session row should succeed");
    tauri_mcp_agent_lib::set_compact_context_repository(
        tauri_mcp_agent_lib::repositories::SqliteCompactContextRepository::new(db),
    );

    // `setup_test_db_with_migrations()` runs `reset_state()`, which also wipes
    // SESSION_BUS and CONCURRENCY_GATE, so the runtime primitives must be
    // initialized only after it: the hard-fallback resume path reads the
    // concurrency gate (`spawn_resume_completion` -> `get_concurrency_gate()`),
    // which panics when unset.
    init_runtime_primitives();

    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );
    handle_compact_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        session_id.to_string(),
        error,
        None,
    )
    .await
    .expect("hard fallback should settle the compaction");

    // DegradedTools stops the retry ladder, so a budget-related error must
    // still land in the hard-fallback branch and store its deterministic
    // summary instead of failing the turn.
    let (snapshot, compaction) = {
        let active = active_sessions.read().await;
        let session = active.get(session_id).expect("active session should exist");
        (
            session.compaction.snapshot().await,
            session.compaction.clone(),
        )
    };
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    let compact_context_slot = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .expect("active session should exist")
            .compact_context
            .clone()
    };
    let compact_context = compact_context_slot.read().await.clone();
    let record = compact_context.expect("hard-fallback summary should be stored");
    assert_eq!(record.to_id, "tail-before-error");
    assert!(!record.summary.is_empty());
    let telemetry = compaction.telemetry_events().await;
    assert!(
        telemetry.iter().any(|event| matches!(
            event.phase,
            tauri_mcp_agent_lib::agent::compaction_telemetry::CompactionTelemetryPhase::HardFallback
        )),
        "hard-fallback telemetry should be recorded"
    );
    let compact_states = recorder.compact_states();
    assert!(
        compact_states
            .iter()
            .any(|state| matches!(&state.phase, CompactStatePhase::Succeeded)),
        "hard fallback should settle the compaction as succeeded"
    );
}

#[tokio::test]
async fn cache_aligned_budget_error_advances_retry_ladder() {
    init_runtime_primitives();

    let session_id = "compact-error-ladder";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let session = build_agent_session(metadata.clone(), true);
    session
        .compaction
        .set_current_request(build_compact_request(session_id))
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        session,
    )])));
    let recorder = Arc::new(RecordingDispatcher::default());
    let dispatcher: Arc<dyn AgentEventDispatcher> = recorder.clone();
    let (_temp_dir, proxy_manager) = build_compaction_handler_proxy_manager().await;

    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );
    handle_compact_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        session_id.to_string(),
        error.clone(),
        None,
    )
    .await
    .expect("ladder step should succeed");

    // CacheAligned with retry_attempt 0 advances the first budget-retry step:
    // the in-flight request clears but recovery progress is kept, and no
    // hard-fallback summary is stored.
    let (snapshot, compaction) = {
        let active = active_sessions.read().await;
        let session = active.get(session_id).expect("active session should exist");
        (
            session.compaction.snapshot().await,
            session.compaction.clone(),
        )
    };
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    assert_eq!(snapshot.retry_attempt, 1);
    assert!(matches!(
        snapshot.recovery_phase,
        CompactionRecoveryPhase::CacheAligned
    ));
    assert_eq!(
        snapshot.last_compacted_tail_id.as_deref(),
        Some("tail-before-error")
    );
    assert!(compaction.current_request().await.is_none());
    let compact_context_slot = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .expect("active session should exist")
            .compact_context
            .clone()
    };
    let compact_context = compact_context_slot.read().await.clone();
    assert!(compact_context.is_none());

    let compact_states = recorder.compact_states();
    assert_eq!(compact_states.len(), 1);
    assert!(matches!(
        &compact_states[0].phase,
        CompactStatePhase::Failed
    ));
    assert_eq!(
        compact_states[0].error.as_deref(),
        Some(error.display_message.as_str())
    );
}

#[tokio::test]
async fn manual_compaction_network_error_keeps_workflow_alive() {
    init_runtime_primitives();

    let session_id = "compact-error-manual-network";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    // build_agent_session(.., false) yields a Manual (non-blocking) compaction.
    let session = build_agent_session(metadata.clone(), false);
    session
        .compaction
        .set_current_request(build_compact_request(session_id))
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        session,
    )])));
    let recorder = Arc::new(RecordingDispatcher::default());
    let dispatcher: Arc<dyn AgentEventDispatcher> = recorder.clone();
    let (_temp_dir, proxy_manager) = build_compaction_handler_proxy_manager().await;

    handle_compact_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        session_id.to_string(),
        AgentRuntimeError::new(
            AgentRuntimeErrorType::NetworkError,
            "connection reset by peer during compact summary",
        ),
        None,
    )
    .await
    .expect("compact error handling should succeed");

    // Manual compaction never blocks the workflow: the session stays Busy and
    // the compact context is untouched.
    let persisted = repo
        .get_session(session_id)
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(persisted.status, SessionStatus::Busy);

    let (status, snapshot, compact_context) = {
        let active = active_sessions.read().await;
        let session = active.get(session_id).expect("active session should exist");
        let status = session.metadata.status.clone();
        let snapshot = session.compaction.snapshot().await;
        let compact_context = session.compact_context.read().await.clone();
        (status, snapshot, compact_context)
    };
    assert_eq!(status, SessionStatus::Busy);
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    assert!(compact_context.is_none());

    assert_eq!(recorder.compact_states().len(), 1);
    assert!(recorder.agent_events().is_empty());
}

#[tokio::test]
async fn manual_compact_failure_clears_flags_without_failing_workflow() {
    init_runtime_primitives();

    let session_id = "compact-error-background";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        build_agent_session(metadata.clone(), false),
    )])));
    let dispatcher = RecordingDispatcher::default();

    handle_compact_error_state(
        &session_repo,
        &active_sessions,
        &dispatcher,
        session_id.to_string(),
        AgentRuntimeError::new(AgentRuntimeErrorType::AiServiceError, "summary call failed"),
    )
    .await
    .expect("compact error handling should succeed");

    let persisted = repo
        .get_session(session_id)
        .await
        .expect("session lookup should succeed")
        .expect("session should exist");
    assert_eq!(persisted.status, SessionStatus::Busy);

    let active = active_sessions.read().await;
    let session = active.get(session_id).expect("active session should exist");
    assert_eq!(session.metadata.status, SessionStatus::Busy);
    let snapshot = session.compaction.snapshot().await;
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    assert_eq!(snapshot.last_compacted_tail_id, None);
    drop(active);

    assert_eq!(dispatcher.compact_states().len(), 1);
    assert!(dispatcher.agent_events().is_empty());
}

#[tokio::test]
async fn compact_failure_records_raw_output_path_on_failed_telemetry() {
    init_runtime_primitives();

    let session_id = "compact-error-raw-output";
    let metadata = build_session_metadata(session_id, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        build_agent_session(metadata.clone(), false),
    )])));
    let dispatcher = RecordingDispatcher::default();
    let raw_path = ".libragent/tool-results/compaction/raw-1-compact-e-tail.md";

    handle_compact_error_state_with_raw_output(
        &session_repo,
        &active_sessions,
        &dispatcher,
        session_id.to_string(),
        AgentRuntimeError::new(AgentRuntimeErrorType::AiServiceError, "stream dropped"),
        Some(raw_path.to_string()),
    )
    .await
    .expect("compact error handling should succeed");

    let compaction = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .expect("active session should exist")
            .compaction
            .clone()
    };
    let events = compaction.telemetry_events().await;
    let failed = events
        .iter()
        .find(|event| {
            matches!(
                event.phase,
                tauri_mcp_agent_lib::agent::compaction_telemetry::CompactionTelemetryPhase::Failed
            )
        })
        .expect("a Failed telemetry event should be recorded");
    assert_eq!(failed.raw_output_path.as_deref(), Some(raw_path));
}

#[test]
fn preflight_context_limit_failure_is_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

/// #3377: a provider context overflow arrives as `ContextLimitError` with the
/// executor HTTP code, so the ladder steps the compaction budget.
#[test]
fn provider_context_overflow_is_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    // What `runtime_error` produces for `ErrorKind::ContextOverflow`: the
    // provider's overflow message and the executor HTTP code.
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "LLM provider returned HTTP 400: {\"error\":{\"code\":400,\"message\":\"request (518 tokens) exceeds the available context size (512 tokens), try increasing it\",\"type\":\"exceed_context_size_error\"}}",
    )
    .with_code("RUST_EXECUTOR_HTTP");

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

/// #3377: the message-substring ladder steps are gone. An unclassified
/// `AiServiceError` whose wording only looks like an overflow no longer steps
/// the compaction ladder.
#[test]
fn overflow_wording_without_a_classification_is_not_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "LLM provider returned HTTP 503: maximum context length exceeded somewhere upstream",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn empty_compaction_response_is_retryable_before_degraded_tools() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "compact() received an empty response from streamChat",
    );

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn invalid_context_state_is_not_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "This session needs a larger context limit. Open Settings, raise Max Input Context, then try again.",
    )
    .with_code("INVALID_CONTEXT_STATE");

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn degraded_tool_phase_stops_retrying_preflight_compaction() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::DegradedTools,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn degraded_tool_phase_does_not_retry_empty_compaction_response() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::DegradedTools,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "compact() received an empty response from streamChat",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

/// #3400: the compaction failure event JSON must say whether the app goes on
/// with the next recovery step. The ladder step event carries
/// `"recovering":true` (the UI stays quiet for the step); the final failure
/// event carries `"recovering":false` (the UI reports it once).
#[tokio::test]
async fn compact_failure_event_json_marks_recovering_ladder_step_and_final_failure() {
    // Ladder step: CacheAligned with a budget-related error advances the
    // retry ladder instead of ending the compaction.
    init_runtime_primitives();

    let ladder_session = "compact-json-ladder";
    let metadata = build_session_metadata(ladder_session, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let session = build_agent_session(metadata.clone(), true);
    session
        .compaction
        .set_current_request(build_compact_request(ladder_session))
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        ladder_session.to_string(),
        session,
    )])));
    let recorder = Arc::new(RecordingDispatcher::default());
    let dispatcher: Arc<dyn AgentEventDispatcher> = recorder.clone();
    let (_temp_dir, proxy_manager) = build_compaction_handler_proxy_manager().await;

    handle_compact_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &proxy_manager,
        &dispatcher,
        ladder_session.to_string(),
        AgentRuntimeError::new(
            AgentRuntimeErrorType::ContextLimitError,
            "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
        ),
        None,
    )
    .await
    .expect("ladder step should succeed");

    let ladder_states = recorder.compact_states();
    assert_eq!(ladder_states.len(), 1);
    let ladder_json =
        serde_json::to_string(&ladder_states[0]).expect("ladder event should serialize");
    assert!(
        ladder_json.contains("\"recovering\":true"),
        "ladder event JSON must mark recovering: {ladder_json}"
    );

    // Final failure: a preflight compaction with a non-budget error ends the
    // compaction and fails the turn.
    init_runtime_primitives();

    let final_session = "compact-json-final";
    let metadata = build_session_metadata(final_session, SessionStatus::Busy);
    let repo = Arc::new(InMemorySessionRepository::new());
    repo.upsert_session(&metadata)
        .await
        .expect("session upsert should succeed");
    let session_repo: Arc<dyn SessionRepository> = repo.clone();

    let session = build_agent_session(metadata.clone(), true);
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        final_session.to_string(),
        session,
    )])));
    let recorder = RecordingDispatcher::default();

    handle_compact_error_state(
        &session_repo,
        &active_sessions,
        &recorder,
        final_session.to_string(),
        AgentRuntimeError::new(
            AgentRuntimeErrorType::NetworkError,
            "connection reset by peer during compact summary",
        ),
    )
    .await
    .expect("compact error handling should succeed");

    let final_states = recorder.compact_states();
    assert_eq!(final_states.len(), 1);
    let final_json = serde_json::to_string(&final_states[0]).expect("final event should serialize");
    assert!(
        final_json.contains("\"recovering\":false"),
        "final failure event JSON must mark recovering: {final_json}"
    );
}
