//! Persist-failure tests for the workflow `finish` module (#3678), extracted
//! from `tests.rs` unchanged: user-facing error messages and WorkflowError
//! emission when persistence or event emission fails.

use super::messages::{
    user_facing_persist_session_missing_error, user_facing_persist_storage_error,
    user_facing_workflow_event_emit_error,
};
use super::persist::mark_error_after_persist_failure;
use super::tests_fixtures::{
    seed_in_memory_session, RecordingDispatcher, WorkflowEventFailingDispatcher,
};
use super::*;
use crate::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use crate::repositories::{InMemorySessionRepository, SessionRepository, SessionStatus};
use std::sync::Arc;

#[test]
fn user_facing_persist_errors_hide_internal_details() {
    assert_eq!(
        user_facing_persist_session_missing_error(),
        "The session could not be found while saving the final response."
    );
    assert!(!user_facing_persist_storage_error().contains("session="));
    assert!(!user_facing_workflow_event_emit_error("WorkflowCompleted").contains("emit"));
}

#[tokio::test]
async fn mark_error_after_persist_failure_emits_workflow_error() {
    crate::init_session_bus(crate::agent::session_bus::SessionBus::new());
    crate::state::init_concurrency_gate(crate::agent::concurrency::ConcurrencyGate::new(
        crate::agent::concurrency::DEFAULT_MAX_ACTIVE_PROCESSES,
        crate::agent::concurrency::DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));

    let session_repo = Arc::new(InMemorySessionRepository::new()) as Arc<dyn SessionRepository>;
    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    seed_in_memory_session(
        &session_repo,
        &active_sessions,
        "sess-persist-mark-error",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    let user_message = user_facing_persist_storage_error();
    mark_error_after_persist_failure(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-persist-mark-error",
        &user_message,
    )
    .await
    .expect("mark error succeeds");

    assert_eq!(
        session_repo
            .get_session("sess-persist-mark-error")
            .await
            .expect("session load")
            .expect("session exists")
            .status,
        SessionStatus::Error
    );
    assert!(dispatcher.agent_events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::WorkflowError { session_id, error }
                if session_id == "sess-persist-mark-error"
                    && error.display_message == user_message
        )
    }));
}

#[tokio::test]
async fn settle_session_and_finalize_error_with_dispatcher_propagates_emit_failure() {
    crate::init_session_bus(crate::agent::session_bus::SessionBus::new());
    crate::state::init_concurrency_gate(crate::agent::concurrency::ConcurrencyGate::new(
        crate::agent::concurrency::DEFAULT_MAX_ACTIVE_PROCESSES,
        crate::agent::concurrency::DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));

    let session_repo = Arc::new(InMemorySessionRepository::new()) as Arc<dyn SessionRepository>;
    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    seed_in_memory_session(
        &session_repo,
        &active_sessions,
        "sess-emit-failure",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = WorkflowEventFailingDispatcher {
        fail_workflow_events: true,
        ..Default::default()
    };
    let runtime_error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "Provider request failed",
    );

    let result = settle_session_and_finalize_error_with_dispatcher(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-emit-failure",
        None,
        runtime_error,
    )
    .await;

    assert_eq!(
        result,
        Err(user_facing_workflow_event_emit_error("WorkflowError"))
    );
    assert_eq!(
        session_repo
            .get_session("sess-emit-failure")
            .await
            .expect("session load")
            .expect("session exists")
            .status,
        SessionStatus::Error
    );
}
