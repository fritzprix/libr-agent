use super::harness::{
    build_agent_session, build_compact_request, build_compaction_handler_proxy_manager,
    build_session_metadata, init_runtime_primitives, RecordingDispatcher,
};
use std::collections::HashMap;
use std::sync::Arc;

use tauri_mcp_agent_lib::agent::compact_recovery::{
    handle_compact_error_state, handle_compact_error_state_with_raw_output,
};
use tauri_mcp_agent_lib::agent::events::AgentEventDispatcher;
use tauri_mcp_agent_lib::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use tauri_mcp_agent_lib::agent::session_manager::handle_compact_error_with_dispatcher;
use tauri_mcp_agent_lib::agent::state::CompactionPhase;
use tauri_mcp_agent_lib::repositories::{
    InMemorySessionRepository, SessionRepository, SessionStatus,
};
use tokio::sync::RwLock;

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
