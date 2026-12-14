use super::harness::{
    assert_blocking_non_budget_error_skips_hard_fallback, build_agent_session,
    build_compact_request, build_compaction_handler_proxy_manager, build_session_metadata,
    init_runtime_primitives, RecordingDispatcher,
};
use crate::common;
use std::collections::HashMap;
use std::sync::Arc;

use tauri_mcp_agent_lib::agent::compact_recovery::handle_compact_error_state;
use tauri_mcp_agent_lib::agent::events::{AgentEvent, AgentEventDispatcher};
use tauri_mcp_agent_lib::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorType, CompactStatePhase,
};
use tauri_mcp_agent_lib::agent::session_manager::handle_compact_error_with_dispatcher;
use tauri_mcp_agent_lib::agent::state::{CompactionPhase, CompactionRecoveryPhase};
use tauri_mcp_agent_lib::repositories::{
    InMemorySessionRepository, SessionRepository, SessionStatus,
};
use tokio::sync::RwLock;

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
