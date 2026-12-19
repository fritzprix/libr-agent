//! Error-settlement tests for the workflow `finish` module (#3678), extracted
//! from `tests.rs` unchanged: the WorkflowError + StopFailure dispatch path
//! (#3071) and the stored last-error summary (#3399).

use super::persist::{transition_to_terminal_status_and_emit_with_hook_sink, TerminalTransition};
use super::tests_fixtures::{
    seed_in_memory_session, RecordingDispatcher, StatusWriteFailingRepository,
};
use super::*;
use crate::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorClass, AgentRuntimeErrorType, SessionLastError,
};
use crate::repositories::{InMemorySessionRepository, SessionRepository, SessionStatus};
use std::sync::Arc;

#[tokio::test]
async fn finalize_session_error_emits_workflow_error_through_shared_helper() {
    // #3071 G1.1/G1.4: Error settlement must go through the shared helper
    // (status Error + WorkflowError). Removing the helper call breaks this.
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
        "sess-finalize-error",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    let error = AgentRuntimeError::new(AgentRuntimeErrorType::RateLimitError, "rate limited");
    let mut stop_failure_recorded = None;
    finalize_session_error_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-finalize-error",
        error,
        |_sessions, sid, error_type| {
            stop_failure_recorded = Some((sid, error_type));
        },
    )
    .await
    .expect("finalize");

    assert_eq!(
        session_repo
            .get_session("sess-finalize-error")
            .await
            .expect("load")
            .expect("exists")
            .status,
        SessionStatus::Error
    );
    let events = dispatcher.agent_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::WorkflowError { session_id, error }
                if session_id == "sess-finalize-error"
                    && matches!(
                        error.error_type,
                        AgentRuntimeErrorType::RateLimitError
                    )
        )),
        "WorkflowError must be emitted before StopFailure is spawned: {events:?}"
    );
    assert_eq!(
        stop_failure_recorded,
        Some(("sess-finalize-error".to_string(), "rate_limit")),
        "StopFailure must be dispatched from the shared Error settlement path"
    );
}

/// #3399: the stored summary keeps only the guide fields, never provider text.
#[tokio::test]
async fn finalize_session_error_stores_guide_summary_without_provider_text() {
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
        "sess-last-error",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    let error = AgentRuntimeError {
        error_class: Some(AgentRuntimeErrorClass::ServerFault),
        recoverable: false,
        ..AgentRuntimeError::new(
            AgentRuntimeErrorType::AiServiceError,
            "sample-provider-text",
        )
        .with_code("HTTP_503")
    };
    finalize_session_error_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-last-error",
        error,
        |_sessions, _sid, _error_type| {},
    )
    .await
    .expect("finalize");

    let stored = session_repo
        .get_last_error("sess-last-error")
        .await
        .expect("load")
        .expect("summary stored");
    assert!(matches!(
        stored.error_type,
        AgentRuntimeErrorType::AiServiceError
    ));
    assert_eq!(
        stored.error_class,
        Some(AgentRuntimeErrorClass::ServerFault)
    );
    assert_eq!(stored.error_code.as_deref(), Some("HTTP_503"));
    assert!(!stored.recoverable);

    let serialized = serde_json::to_string(&stored).expect("serialize");
    assert!(
        !serialized.contains("sample-provider-text"),
        "raw provider text must never be stored: {serialized}"
    );

    // The summary write must not touch `status_reason` (#3399 background).
    let session = session_repo
        .get_session("sess-last-error")
        .await
        .expect("load")
        .expect("exists");
    assert!(session.status_reason.is_none());
}

/// #3399: any later status change clears the stored summary.
#[tokio::test]
async fn status_change_clears_stored_last_error() {
    let session_repo = Arc::new(InMemorySessionRepository::new()) as Arc<dyn SessionRepository>;
    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    seed_in_memory_session(
        &session_repo,
        &active_sessions,
        "sess-last-error-clear",
        SessionStatus::Busy,
    )
    .await;

    let summary = SessionLastError {
        error_type: AgentRuntimeErrorType::NetworkError,
        error_class: Some(AgentRuntimeErrorClass::Transient),
        error_code: None,
        recoverable: true,
    };
    session_repo
        .set_last_error("sess-last-error-clear", Some(&summary))
        .await
        .expect("store");
    assert!(session_repo
        .get_last_error("sess-last-error-clear")
        .await
        .expect("load")
        .is_some());

    session_repo
        .update_status("sess-last-error-clear", SessionStatus::Busy, None)
        .await
        .expect("status change");
    assert!(
        session_repo
            .get_last_error("sess-last-error-clear")
            .await
            .expect("load")
            .is_none(),
        "a status change must clear the stored summary"
    );
}

/// #3399: a second `finalize_session_error` replaces the stored summary.
#[tokio::test]
async fn second_finalize_replaces_stored_last_error() {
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
        "sess-last-error-replace",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    finalize_session_error_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-last-error-replace",
        AgentRuntimeError::new(AgentRuntimeErrorType::RateLimitError, "first"),
        |_sessions, _sid, _error_type| {},
    )
    .await
    .expect("first finalize");
    finalize_session_error_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-last-error-replace",
        AgentRuntimeError::new(AgentRuntimeErrorType::AuthenticationError, "second"),
        |_sessions, _sid, _error_type| {},
    )
    .await
    .expect("second finalize");

    let stored = session_repo
        .get_last_error("sess-last-error-replace")
        .await
        .expect("load")
        .expect("summary stored");
    assert!(matches!(
        stored.error_type,
        AgentRuntimeErrorType::AuthenticationError
    ));
}

/// #3399: `upsert_session` writes metadata only, never the summary column.
#[tokio::test]
async fn upsert_session_does_not_change_stored_last_error() {
    let session_repo = Arc::new(InMemorySessionRepository::new()) as Arc<dyn SessionRepository>;
    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    seed_in_memory_session(
        &session_repo,
        &active_sessions,
        "sess-last-error-upsert",
        SessionStatus::Busy,
    )
    .await;

    let summary = SessionLastError {
        error_type: AgentRuntimeErrorType::AiServiceError,
        error_class: Some(AgentRuntimeErrorClass::ServerFault),
        error_code: Some("HTTP_503".to_string()),
        recoverable: false,
    };
    session_repo
        .set_last_error("sess-last-error-upsert", Some(&summary))
        .await
        .expect("store");

    let metadata = session_repo
        .get_session("sess-last-error-upsert")
        .await
        .expect("load")
        .expect("exists");
    session_repo
        .upsert_session(&metadata)
        .await
        .expect("upsert");

    let stored = session_repo
        .get_last_error("sess-last-error-upsert")
        .await
        .expect("load")
        .expect("summary survives upsert");
    assert_eq!(stored.error_code.as_deref(), Some("HTTP_503"));
}

#[tokio::test]
async fn settle_to_idle_does_not_leave_session_in_error() {
    // #3071 G1.4: normal Idle settlement must not use the Error/StopFailure path.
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
        "sess-idle-no-stop-failure",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    let mut stop_failure_emitted = false;
    transition_to_terminal_status_and_emit_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-idle-no-stop-failure",
        TerminalTransition {
            status: SessionStatus::Idle,
            event: AgentEvent::WorkflowCompleted {
                session_id: "sess-idle-no-stop-failure".to_string(),
                reason: WorkflowCompletionReason::Natural,
                stop_reason: None,
            },
            event_label: "WorkflowCompleted",
        },
        |_sessions, _sid, _error_type| {
            stop_failure_emitted = true;
        },
    )
    .await
    .expect("idle settle");

    assert_eq!(
        session_repo
            .get_session("sess-idle-no-stop-failure")
            .await
            .expect("load")
            .expect("exists")
            .status,
        SessionStatus::Idle
    );
    assert!(
        !dispatcher
            .agent_events()
            .iter()
            .any(|e| matches!(e, AgentEvent::WorkflowError { .. })),
        "Idle settlement must not emit WorkflowError"
    );
    assert!(
        !stop_failure_emitted,
        "Idle settlement must not dispatch StopFailure"
    );
}

#[tokio::test]
async fn finalize_session_error_emits_workflow_error_when_status_write_fails() {
    // #3071 G2.1 / G3.1: the WorkflowError emission and StopFailure dispatch
    // must not depend on the persisted status write succeeding, observed
    // through an injected sink with no test branch in production dispatch.
    crate::init_session_bus(crate::agent::session_bus::SessionBus::new());
    crate::state::init_concurrency_gate(crate::agent::concurrency::ConcurrencyGate::new(
        crate::agent::concurrency::DEFAULT_MAX_ACTIVE_PROCESSES,
        crate::agent::concurrency::DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));

    let session_repo = Arc::new(StatusWriteFailingRepository::new()) as Arc<dyn SessionRepository>;
    let active_sessions = Arc::new(RwLock::new(HashMap::new()));
    seed_in_memory_session(
        &session_repo,
        &active_sessions,
        "sess-finalize-error-write-fail",
        SessionStatus::Busy,
    )
    .await;

    let dispatcher = RecordingDispatcher::default();
    let error = AgentRuntimeError::new(AgentRuntimeErrorType::NetworkError, "network down");
    let mut stop_failure_recorded = None;
    finalize_session_error_with_hook_sink(
        &session_repo,
        &active_sessions,
        &dispatcher,
        "sess-finalize-error-write-fail",
        error,
        |_sessions, sid, error_type| {
            stop_failure_recorded = Some((sid, error_type));
        },
    )
    .await
    .expect("Error settlement must complete despite a failed status write");

    let events = dispatcher.agent_events();
    assert!(
        events.iter().any(|e| matches!(
            e,
            AgentEvent::WorkflowError { session_id, .. }
                if session_id == "sess-finalize-error-write-fail"
        )),
        "WorkflowError must be emitted even when the Error status write fails: {events:?}"
    );
    assert_eq!(
        stop_failure_recorded,
        Some(("sess-finalize-error-write-fail".to_string(), "network")),
        "StopFailure must be dispatched even when the Error status write fails"
    );
}
