// ─── #3538 G1.3: provider-slot seam of the tool-approval wait ───────────────

mod approval_slot_tests {
    use crate::agent::concurrency::ConcurrencyGate;
    use crate::agent::events::{AgentEvent, AgentEventDispatcher};
    use crate::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
    use crate::agent::state::{build_test_session, PendingApprovalKind};
    use crate::agent::tool_approvals::ToolApprovalRequest;
    use crate::mcp::service_proxy_manager::MCPServiceProxyManager;
    use crate::repositories::{SessionRepository, SessionStatus, SqliteSessionRepository};
    use crate::session::SessionManager;
    use migration::{Migrator, MigratorTrait};
    use sea_orm::{ConnectOptions, Database};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    use super::super::approval::{ApprovalOutcome, ToolExecutionContext};
    use super::super::approval_run::{handle_approval_outcome, GateStep, ToolCallInput};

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

    /// The approval wait blocks on a human: the seam must release the
    /// session's provider slot before `rx.await`, so another session on the
    /// same provider can run LLM work while this one waits (#3538 G1.3).
    #[tokio::test]
    async fn request_approval_releases_the_session_provider_slot() {
        let db = Database::connect(ConnectOptions::new("sqlite::memory:".to_string()))
            .await
            .expect("in-memory database");
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(db.clone()));
        let proxy_manager = Arc::new(MCPServiceProxyManager::new(
            Arc::new(db),
            Arc::new(SessionManager::new().expect("session manager")),
        ));

        let mut sessions = HashMap::new();
        let mut session = build_test_session("s1");
        session.metadata.status = SessionStatus::Busy;
        let gate = ConcurrencyGate::new(2, 4);
        session.provider_llm_permit = Some(gate.acquire_llm_request("p1").await.expect("slot"));
        sessions.insert("s1".to_string(), session);
        let sessions = Arc::new(RwLock::new(sessions));

        let ctx = ToolExecutionContext {
            session_repo: &session_repo,
            active_sessions: &sessions,
            proxy_manager: &proxy_manager,
            dispatcher: &NoopDispatcher,
            session_id: "s1",
            workflow_execution: 0,
        };
        let approval = ToolApprovalRequest {
            description: "policy requires approval".to_string(),
            input_preview: "{\"cmd\":\"rm\"}".to_string(),
            masked_arguments: None,
            enforced_in_unsafe: false,
            timeout: None,
        };

        let wait = ctx.request_approval(
            "tc1",
            "workspace__runShell",
            "{}",
            &approval,
            PendingApprovalKind::Standard,
        );
        let driver = async {
            for _ in 0..200 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                let taken = match sessions.read().await.get("s1") {
                    Some(session) => {
                        let mut approvals = session.pending_approvals.write().await;
                        approvals.remove("tc1")
                    }
                    None => None,
                };
                if let Some(data) = taken {
                    let _ = data.sender.send(true);
                    return;
                }
            }
            panic!("the pending approval never appeared");
        };
        let (outcome, ()) = tokio::join!(wait, driver);

        assert!(matches!(outcome, ApprovalOutcome::Approved));
        let holder = sessions.read().await;
        assert!(
            holder
                .get("s1")
                .expect("session")
                .provider_llm_permit
                .is_none(),
            "request_approval must release the provider slot before waiting (#3538)"
        );
    }

    // ─── #3523: a code-enforced card that nobody answers ─────────────────────

    /// Records the events a test asserts on.
    #[derive(Default)]
    struct RecordingDispatcher {
        events: std::sync::Mutex<Vec<AgentEvent>>,
    }

    impl AgentEventDispatcher for RecordingDispatcher {
        fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
            self.events.lock().expect("lock").push(event);
            Ok(())
        }
        fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
            Ok(())
        }
        fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
            Ok(())
        }
    }

    /// A code-enforced card that stops waiting after `timeout` (#3523).
    fn enforced_approval(timeout: std::time::Duration) -> ToolApprovalRequest {
        ToolApprovalRequest {
            description: "code requires approval".to_string(),
            input_preview: "{}".to_string(),
            masked_arguments: None,
            enforced_in_unsafe: true,
            timeout: Some(timeout),
        }
    }

    struct ApprovalHarness {
        session_repo: Arc<dyn SessionRepository>,
        sessions: Arc<RwLock<HashMap<String, crate::agent::state::AgentSession>>>,
        proxy_manager: Arc<MCPServiceProxyManager>,
        dispatcher: Arc<RecordingDispatcher>,
        db: Arc<sea_orm::DatabaseConnection>,
    }

    async fn approval_harness() -> ApprovalHarness {
        crate::lifecycle::database::register_sqlite_vec();
        let db = Database::connect(ConnectOptions::new("sqlite::memory:".to_string()))
            .await
            .expect("in-memory database");
        Migrator::up(&db, None)
            .await
            .expect("migrations should run");
        let db = Arc::new(db);
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(db.as_ref().clone()));
        let mut session = build_test_session("s1");
        session.metadata.status = SessionStatus::Busy;
        session_repo
            .upsert_session(&session.metadata)
            .await
            .expect("session row");
        let sessions = Arc::new(RwLock::new(HashMap::from([("s1".to_string(), session)])));
        ApprovalHarness {
            session_repo,
            sessions,
            proxy_manager: Arc::new(MCPServiceProxyManager::new(
                Arc::clone(&db),
                Arc::new(SessionManager::new().expect("session manager")),
            )),
            dispatcher: Arc::new(RecordingDispatcher::default()),
            db,
        }
    }

    #[tokio::test]
    async fn a_timed_out_approval_dismisses_its_card_and_clears_attention() {
        let harness = approval_harness().await;
        let ctx = ToolExecutionContext {
            session_repo: &harness.session_repo,
            active_sessions: &harness.sessions,
            proxy_manager: &harness.proxy_manager,
            dispatcher: harness.dispatcher.as_ref(),
            session_id: "s1",
            workflow_execution: 0,
        };

        let outcome = ctx
            .request_approval(
                "tc1",
                "tool__selectTools",
                "{}",
                &enforced_approval(std::time::Duration::from_millis(50)),
                PendingApprovalKind::Hard,
            )
            .await;

        assert!(
            matches!(outcome, ApprovalOutcome::TimedOut),
            "an unanswered card must time out instead of waiting forever"
        );
        let holder = harness.sessions.read().await;
        assert!(
            holder
                .get("s1")
                .expect("session")
                .pending_approvals
                .read()
                .await
                .is_empty(),
            "the timed-out card must leave pending_approvals"
        );
        drop(holder);

        let stored = harness
            .session_repo
            .get_session("s1")
            .await
            .expect("read session")
            .expect("session row");
        assert!(
            stored.last_attention_reason.is_none(),
            "nothing waits for the user any more, so the attention marker goes"
        );

        let events = harness.dispatcher.events.lock().expect("lock");
        assert!(
            events.iter().any(|event| matches!(
                event,
                AgentEvent::ToolExecutionApprovalResolved {
                    tool_call_id,
                    approved: false,
                    ..
                } if tool_call_id == "tc1"
            )),
            "the UI must be told to close the timed-out card"
        );
    }

    #[tokio::test]
    async fn a_timed_out_approval_keeps_the_attention_of_another_waiting_card() {
        let harness = approval_harness().await;
        {
            let holder = harness.sessions.read().await;
            let mut approvals = holder
                .get("s1")
                .expect("session")
                .pending_approvals
                .write()
                .await;
            let (sender, _rx) = tokio::sync::oneshot::channel();
            approvals.insert(
                "tc2".to_string(),
                crate::agent::state::PendingApprovalData {
                    sender,
                    tool_name: "workspace__runShell".to_string(),
                    arguments: "{}".to_string(),
                    approval_kind: PendingApprovalKind::Hard,
                    request_id: None,
                    description: None,
                    input_preview: None,
                },
            );
        }
        let ctx = ToolExecutionContext {
            session_repo: &harness.session_repo,
            active_sessions: &harness.sessions,
            proxy_manager: &harness.proxy_manager,
            dispatcher: harness.dispatcher.as_ref(),
            session_id: "s1",
            workflow_execution: 0,
        };

        let outcome = ctx
            .request_approval(
                "tc1",
                "tool__selectTools",
                "{}",
                &enforced_approval(std::time::Duration::from_millis(50)),
                PendingApprovalKind::Hard,
            )
            .await;
        assert!(matches!(outcome, ApprovalOutcome::TimedOut));

        let holder = harness.sessions.read().await;
        let approvals = holder
            .get("s1")
            .expect("session")
            .pending_approvals
            .read()
            .await;
        assert!(!approvals.contains_key("tc1"));
        assert!(
            approvals.contains_key("tc2"),
            "another card still waits for the user"
        );
        drop(approvals);
        drop(holder);

        let stored = harness
            .session_repo
            .get_session("s1")
            .await
            .expect("read session")
            .expect("session row");
        assert!(
            stored.last_attention_reason.is_some(),
            "a card still waits, so the attention marker stays"
        );
    }

    fn message_text(message: &crate::models::chat::Message) -> String {
        message
            .content
            .iter()
            .filter_map(|content| match content {
                crate::mcp::types::MCPContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// #3523 AC4: the production gate the tool loop calls — not
    /// `request_approval` alone — must stop the batch on a timed-out card,
    /// record the guided timeout result for the unanswered call (not a
    /// rejection), and tombstone the remaining calls of the batch.
    #[tokio::test]
    async fn a_timed_out_approval_tombstones_the_batch_and_continues() {
        let _global = crate::state::lock_test_global_state().await;
        let harness = approval_harness().await;
        // `continue_after_tool` persists the tool messages through the global
        // repositories and reads the context settings from the settings repo.
        crate::state::set_message_repository(crate::repositories::SqliteMessageRepository::new(
            harness.db.as_ref().clone(),
        ));
        crate::state::set_settings_repository(crate::repositories::SqliteSettingsRepository::new(
            harness.db.as_ref().clone(),
        ));

        {
            let mut holder = harness.sessions.write().await;
            let session = holder.get_mut("s1").expect("session");
            session.pending_execution = Some(crate::agent::state::PendingToolExecution {
                message_id: "assistant-open".to_string(),
                total_expected: 2,
                tool_names: HashMap::from([
                    ("tc1".to_string(), "tool__selectTools".to_string()),
                    ("tc2".to_string(), "workspace__readFile".to_string()),
                ]),
                expected_tool_call_ids: std::collections::HashSet::from([
                    "tc1".to_string(),
                    "tc2".to_string(),
                ]),
                completed_tool_call_ids: std::collections::HashSet::new(),
                deferred_history_append: Vec::new(),
            });
        }

        let remaining = vec![crate::agent::types::ToolCall {
            id: "tc2".to_string(),
            r#type: "function".to_string(),
            function: crate::agent::types::ToolCallFunction {
                name: "workspace__readFile".to_string(),
                arguments: "{}".to_string(),
            },
        }];
        let ctx = ToolExecutionContext {
            session_repo: &harness.session_repo,
            active_sessions: &harness.sessions,
            proxy_manager: &harness.proxy_manager,
            dispatcher: harness.dispatcher.as_ref(),
            session_id: "s1",
            workflow_execution: 0,
        };

        let step = handle_approval_outcome(
            &ctx,
            &ToolCallInput::new("tc1", "tool__selectTools", "{}"),
            &serde_json::json!({}),
            &enforced_approval(std::time::Duration::from_millis(50)),
            PendingApprovalKind::Hard,
            &remaining,
        )
        .await;

        assert!(
            matches!(step, GateStep::StopBatch),
            "a timed-out card must stop the rest of the batch"
        );

        let holder = harness.sessions.read().await;
        let session = holder.get("s1").expect("session");
        let messages = session.messages.read().await;
        let tool_message = |tool_call_id: &str| {
            messages
                .iter()
                .find(|message| {
                    message.role == "tool" && message.tool_call_id.as_deref() == Some(tool_call_id)
                })
                .cloned()
        };

        let timed_out = tool_message("tc1")
            .expect("the timed-out call must continue the workflow with a tool result");
        let timed_out_text = message_text(&timed_out);
        assert!(
            timed_out_text.contains(
                "User approval for `tool__selectTools` timed out, so the tool call was not executed."
            ),
            "the call gets the guided timeout result: {timed_out_text}"
        );
        assert!(
            timed_out_text.contains("Continue the task with the tools you already have"),
            "the guidance tells the agent to keep going: {timed_out_text}"
        );
        assert!(
            !timed_out_text.contains("User rejected"),
            "a timeout is not a rejection: {timed_out_text}"
        );
        assert!(
            timed_out
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("structuredContent"))
                .and_then(|structured| structured.get("cancellation"))
                .is_none(),
            "the timed-out call must not carry a user-cancel tombstone"
        );

        let tombstone =
            tool_message("tc2").expect("the remaining call must get a cancel tombstone");
        let tombstone_text = message_text(&tombstone);
        assert!(
            tombstone_text.contains("cancelled by user"),
            "the remaining call is labelled as a user cancel: {tombstone_text}"
        );
        assert_eq!(
            tombstone
                .metadata
                .as_ref()
                .and_then(|metadata| metadata.get("structuredContent"))
                .and_then(|structured| structured.get("cancellation"))
                .and_then(|cancellation| cancellation.get("status")),
            Some(&serde_json::json!("cancelled")),
            "the tombstone carries the cancellation metadata"
        );
        assert!(
            session.pending_execution.is_none(),
            "the batch is complete once every call has a result"
        );
    }
}
