use super::harness::{
    build_agent_session, build_compact_request, build_compaction_handler_proxy_manager,
    build_session_metadata, init_runtime_primitives, RecordingDispatcher,
};
use std::collections::HashMap;
use std::sync::Arc;

use tauri_mcp_agent_lib::agent::compact_recovery::handle_compact_error_state;
use tauri_mcp_agent_lib::agent::events::AgentEventDispatcher;
use tauri_mcp_agent_lib::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use tauri_mcp_agent_lib::agent::session_manager::handle_compact_error_with_dispatcher;
use tauri_mcp_agent_lib::repositories::{
    InMemorySessionRepository, SessionRepository, SessionStatus,
};
use tokio::sync::RwLock;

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
