// Terminal-message persistence and settle-to-idle tests.
//
// Test bodies moved verbatim from the former monolith (#3443).
use super::harness::*;

#[tokio::test]
async fn persist_terminal_assistant_sync_makes_cache_only_message_durable_before_idle() {
    let harness = SettlementHarness::new("sess-settlement-durability", SessionStatus::Busy).await;
    let terminal = build_assistant_message(
        &harness.session_id,
        "asst-terminal",
        "All subtasks completed.",
    );
    harness.push_assistant_to_cache(terminal.clone()).await;

    let db_before = harness
        .message_repo
        .get_messages_by_session(&harness.session_id, 10)
        .await
        .expect("db load before persist");
    assert!(db_before.is_empty());

    persist_terminal_assistant_sync(
        &harness.active_sessions,
        &harness.session_id,
        Some(&terminal),
    )
    .await
    .expect("persist succeeds");

    let messages_for_check_session = fetch_session_messages_for_result(
        &StorageSessionId::from_resolved(harness.session_id.clone()),
        50,
    )
    .await
    .expect("checkSession message fetch");
    assert_eq!(
        latest_session_output(&messages_for_check_session),
        "All subtasks completed."
    );
}

#[tokio::test]
async fn settle_session_and_go_idle_persists_terminal_message_and_sets_idle() {
    let harness = SettlementHarness::new("sess-settle-go-idle-success", SessionStatus::Busy).await;
    let terminal = build_assistant_message(
        &harness.session_id,
        "asst-idle-success",
        "Workflow finished cleanly.",
    );

    let settled = settle_session_and_go_idle_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &NeverRestart,
        harness.dispatcher.as_ref(),
        &harness.session_id,
        Some(&terminal),
        WorkflowCompletionReason::Natural,
        None,
    )
    .await
    .expect("settlement succeeds");

    assert!(!settled);
    assert_eq!(harness.session_status().await, SessionStatus::Idle);
    assert_eq!(harness.in_memory_status().await, SessionStatus::Idle);
    assert!(harness.dispatcher.agent_events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::WorkflowCompleted {
                session_id,
                reason: WorkflowCompletionReason::Natural,
                stop_reason: None,
            } if session_id == &harness.session_id
        )
    }));

    let messages_for_check_session = fetch_session_messages_for_result(
        &StorageSessionId::from_resolved(harness.session_id.clone()),
        50,
    )
    .await
    .expect("checkSession message fetch");
    assert_eq!(
        latest_session_output(&messages_for_check_session),
        "Workflow finished cleanly."
    );
}

#[tokio::test]
async fn settle_session_and_finalize_error_persists_terminal_message_and_sets_error() {
    let harness = SettlementHarness::new("sess-settle-finalize-error", SessionStatus::Busy).await;
    let terminal = build_assistant_message(
        &harness.session_id,
        "asst-error-final",
        "Provider request failed while finishing.",
    );
    let runtime_error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "Provider request failed",
    );

    settle_session_and_finalize_error_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        harness.dispatcher.as_ref(),
        &harness.session_id,
        Some(&terminal),
        runtime_error,
    )
    .await
    .expect("error settlement succeeds");

    assert_eq!(harness.session_status().await, SessionStatus::Error);
    assert_eq!(harness.in_memory_status().await, SessionStatus::Error);
    assert!(harness.dispatcher.agent_events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::WorkflowError { session_id, .. } if session_id == &harness.session_id
        )
    }));
}

#[tokio::test]
async fn continue_workflow_if_pending_events_returns_false_when_queue_is_empty() {
    let harness = SettlementHarness::new("sess-continue-no-pending", SessionStatus::Busy).await;

    let restarted = continue_workflow_if_pending_events(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        harness.dispatcher.as_ref(),
        &NeverRestart,
        &harness.session_id,
    )
    .await
    .expect("pending check succeeds");

    assert!(!restarted);
    assert_eq!(harness.session_status().await, SessionStatus::Busy);
}

#[tokio::test]
async fn settlement_persists_terminal_message_before_pending_restart_decision() {
    let harness = SettlementHarness::new("sess-settle-pending-restart", SessionStatus::Busy).await;
    let terminal = build_assistant_message(
        &harness.session_id,
        "asst-pending-restart",
        "Partial answer before restart.",
    );
    harness.queue_pending_message("queued-user-msg").await;

    assert!(
        session_has_pending_events(&harness.active_sessions, &harness.session_id).await,
        "pending events must be visible before the settlement restart decision"
    );

    persist_terminal_assistant_sync(
        &harness.active_sessions,
        &harness.session_id,
        Some(&terminal),
    )
    .await
    .expect("terminal message must be durable before restart");

    assert_eq!(harness.session_status().await, SessionStatus::Busy);
    assert_eq!(harness.in_memory_status().await, SessionStatus::Busy);

    let db_messages = harness
        .message_repo
        .get_messages_by_session(&harness.session_id, 10)
        .await
        .expect("terminal message should be durable before restart");
    assert_eq!(db_messages.len(), 1);
    assert_eq!(db_messages[0].id, "asst-pending-restart");
}

#[tokio::test]
async fn finish_window_pending_detection_matches_second_idle_guard_input() {
    let harness = SettlementHarness::new("sess-finish-window", SessionStatus::Busy).await;

    assert!(
        !session_has_pending_events(&harness.active_sessions, &harness.session_id).await,
        "first pending scan should see an empty queue"
    );

    harness.queue_pending_message("queued-during-finish").await;

    assert!(
        session_has_pending_events(&harness.active_sessions, &harness.session_id).await,
        "second idle guard must observe messages injected after the first pending scan"
    );
}

#[tokio::test]
async fn persist_terminal_assistant_sync_fails_when_cache_session_missing() {
    let harness = SettlementHarness::new("sess-persist-cache-miss", SessionStatus::Busy).await;

    let error =
        persist_terminal_assistant_sync(&harness.active_sessions, "missing-session-id", None)
            .await
            .expect_err("cache lookup should fail when the session is absent");

    assert!(error.contains("could not be found while saving the final response"));
}

#[tokio::test]
async fn settle_session_and_go_idle_returns_error_when_terminal_cache_lookup_fails() {
    let harness = SettlementHarness::new("sess-settle-persist-failure", SessionStatus::Busy).await;

    let result = settle_session_and_go_idle_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &NeverRestart,
        harness.dispatcher.as_ref(),
        "missing-session-id",
        None,
        WorkflowCompletionReason::Natural,
        None,
    )
    .await;

    assert!(result.is_err());
    assert!(result
        .expect_err("settlement should fail")
        .contains("could not be found while saving the final response"));
    assert_eq!(harness.session_status().await, SessionStatus::Busy);
}

#[tokio::test]
async fn settle_session_and_finalize_error_returns_error_when_terminal_cache_lookup_fails() {
    let harness =
        SettlementHarness::new("sess-finalize-persist-failure", SessionStatus::Busy).await;
    let runtime_error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "Provider request failed",
    );

    let result = settle_session_and_finalize_error_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        harness.dispatcher.as_ref(),
        "missing-session-id",
        None,
        runtime_error,
    )
    .await;

    assert!(result.is_err());
    assert!(result
        .expect_err("settlement should fail")
        .contains("could not be found while saving the final response"));
    assert_eq!(harness.session_status().await, SessionStatus::Busy);
}

#[tokio::test]
async fn settle_session_and_go_idle_returns_error_when_workflow_completed_emit_fails() {
    let harness =
        SettlementHarness::new("sess-settle-idle-emit-failure", SessionStatus::Busy).await;
    let terminal = build_assistant_message(
        &harness.session_id,
        "asst-idle-emit-failure",
        "Workflow finished but UI notify failed.",
    );
    let dispatcher = WorkflowEventFailingDispatcher {
        fail_workflow_events: true,
        ..Default::default()
    };

    let result = settle_session_and_go_idle_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &harness.proxy_manager,
        &NeverRestart,
        &dispatcher,
        &harness.session_id,
        Some(&terminal),
        WorkflowCompletionReason::Natural,
        None,
    )
    .await;

    assert!(result.is_err());
    assert!(result
        .expect_err("settlement should fail when WorkflowCompleted emit fails")
        .contains("UI could not be notified"));
    assert_eq!(harness.session_status().await, SessionStatus::Idle);
    assert_eq!(harness.in_memory_status().await, SessionStatus::Idle);
    assert!(dispatcher.agent_events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::StatusChanged {
                session_id,
                status: SessionStatus::Idle,
                ..
            } if session_id == &harness.session_id
        )
    }));
    assert!(!dispatcher
        .agent_events()
        .iter()
        .any(|event| { matches!(event, AgentEvent::WorkflowCompleted { .. }) }));
}

#[tokio::test]
async fn settle_session_and_finalize_error_returns_error_when_workflow_error_emit_fails() {
    let harness =
        SettlementHarness::new("sess-settle-error-emit-failure", SessionStatus::Busy).await;
    let runtime_error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "Provider request failed",
    );
    let dispatcher = WorkflowEventFailingDispatcher {
        fail_workflow_events: true,
        ..Default::default()
    };

    let result = settle_session_and_finalize_error_with_dispatcher(
        &harness.session_repo,
        &harness.active_sessions,
        &dispatcher,
        &harness.session_id,
        None,
        runtime_error,
    )
    .await;

    assert!(result.is_err());
    assert!(result
        .expect_err("settlement should fail when WorkflowError emit fails")
        .contains("UI could not be notified"));
    assert_eq!(harness.session_status().await, SessionStatus::Error);
    assert!(dispatcher.agent_events().iter().any(|event| {
        matches!(
            event,
            AgentEvent::StatusChanged {
                session_id,
                status: SessionStatus::Error,
                ..
            } if session_id == &harness.session_id
        )
    }));
    assert!(!dispatcher
        .agent_events()
        .iter()
        .any(|event| { matches!(event, AgentEvent::WorkflowError { .. }) }));
}
