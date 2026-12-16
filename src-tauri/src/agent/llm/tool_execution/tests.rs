mod pre_tool_hook_tests {
    use super::super::{apply_pre_tool_hook_decision, PreToolHookResolution};
    use crate::agent::state::PendingApprovalKind;
    use crate::agent::tool_approvals::ToolApprovalRequest;
    use crate::services::hooks::HookDecision;

    fn sample_req() -> ToolApprovalRequest {
        ToolApprovalRequest {
            description: "policy requires approval".to_string(),
            input_preview: "{\"cmd\":\"rm\"}".to_string(),
            masked_arguments: None,
            enforced_in_unsafe: false,
            timeout: None,
        }
    }

    #[test]
    fn block_always_wins_and_propagates_reason() {
        for (req, hard) in [
            (None, false),
            (Some(sample_req()), false),
            (Some(sample_req()), true),
        ] {
            let res = apply_pre_tool_hook_decision(
                "workspace__runShell",
                "{}",
                req,
                hard,
                Some(HookDecision::Block),
                Some("denied by policy hook".to_string()),
            );
            assert_eq!(
                res,
                PreToolHookResolution::Block {
                    reason: "denied by policy hook".to_string()
                }
            );
        }

        let fallback = apply_pre_tool_hook_decision(
            "workspace__runShell",
            "{}",
            None,
            false,
            Some(HookDecision::Block),
            Some("   ".to_string()),
        );
        assert_eq!(
            fallback,
            PreToolHookResolution::Block {
                reason: "Tool 'workspace__runShell' blocked by PreToolUse hook.".to_string()
            }
        );
    }

    #[test]
    fn allow_clears_standard_approval_but_never_clears_hard_approval() {
        let standard = apply_pre_tool_hook_decision(
            "workspace__writeFile",
            "{}",
            Some(sample_req()),
            false,
            Some(HookDecision::Allow),
            None,
        );
        assert_eq!(standard, PreToolHookResolution::Execute);

        let hard = apply_pre_tool_hook_decision(
            "workspace__runShell",
            "{}",
            Some(sample_req()),
            true,
            Some(HookDecision::Allow),
            None,
        );
        assert_eq!(
            hard,
            PreToolHookResolution::RequestApproval {
                request: sample_req(),
                kind: PendingApprovalKind::Hard,
            }
        );
    }

    #[test]
    fn ask_forces_confirmation_even_when_runtime_had_no_approval_request() {
        // Simulates YOLO mode where `approval_request_for_runtime` returned None.
        let yolo_ask = apply_pre_tool_hook_decision(
            "workspace__runShell",
            "{\"cmd\":\"ls\"}",
            None,
            false,
            Some(HookDecision::Ask),
            Some("confirm shell command".to_string()),
        );
        assert_eq!(
            yolo_ask,
            PreToolHookResolution::RequestApproval {
                request: ToolApprovalRequest {
                    description: "confirm shell command".to_string(),
                    input_preview: "{\"cmd\":\"ls\"}".to_string(),
                    masked_arguments: None,
                    enforced_in_unsafe: false,
                    timeout: None,
                },
                kind: PendingApprovalKind::Standard,
            }
        );

        let hard_ask = apply_pre_tool_hook_decision(
            "workspace__runShell",
            "{}",
            Some(sample_req()),
            true,
            Some(HookDecision::Ask),
            None,
        );
        assert_eq!(
            hard_ask,
            PreToolHookResolution::RequestApproval {
                request: sample_req(),
                kind: PendingApprovalKind::Hard,
            }
        );
    }

    #[test]
    fn none_decision_preserves_runtime_policy() {
        assert_eq!(
            apply_pre_tool_hook_decision("t", "{}", None, false, None, None),
            PreToolHookResolution::Execute
        );
        assert_eq!(
            apply_pre_tool_hook_decision("t", "{}", Some(sample_req()), false, None, None),
            PreToolHookResolution::RequestApproval {
                request: sample_req(),
                kind: PendingApprovalKind::Standard,
            }
        );
    }

    /// The `Notification` type string a tool-approval prompt emits is the
    /// Claude Code one, so a plugin can match it by name (#3005).
    #[test]
    fn permission_prompt_is_the_claude_code_notification_type() {
        use super::super::approval::NOTIFICATION_PERMISSION_PROMPT;
        assert_eq!(
            NOTIFICATION_PERMISSION_PROMPT, "permission_prompt",
            "the emitted type string must stay the Claude Code value"
        );
        // Matchers are regexes, so an anchored pattern reaches it too.
        assert!(crate::services::hooks::matcher_matches(
            Some("permission_prompt"),
            NOTIFICATION_PERMISSION_PROMPT
        ));
        assert!(crate::services::hooks::matcher_matches(
            Some("^permission_.*$"),
            NOTIFICATION_PERMISSION_PROMPT
        ));
    }
}

mod pending_approval_tests {
    use super::super::approval::{build_pending_approval, ToolCallRef};
    use crate::agent::events::AgentEvent;
    use crate::agent::state::PendingApprovalKind;
    use crate::agent::tool_approvals::{
        evaluate_tool_execution_policy, ToolApprovalRequest, ToolExecutionPolicyDecision,
    };
    use tokio::sync::oneshot;

    fn event_arguments(event: &AgentEvent) -> &str {
        let AgentEvent::ToolExecutionRequiresApproval { arguments, .. } = event else {
            panic!("expected a ToolExecutionRequiresApproval event");
        };
        arguments
    }

    /// #2968 (gatekeeper G1.1): the arguments stored in `pending_approvals` (the
    /// source for the Session API listing and the resume re-emit) and the
    /// arguments emitted for the approval card both come from the request's
    /// masked arguments — a literal query value, header or fragment never
    /// reaches either.
    #[tokio::test]
    async fn mcp_server_approval_stores_and_emits_masked_arguments() {
        let args = serde_json::json!({
            "name": "svc",
            "transport": {
                "type": "http",
                "url": "http://127.0.0.1:9001/mcp?token=literal-secret&key={{secret:URLKEY}}#frag",
                "headers": { "Authorization": "Bearer literal-header" },
            },
        });
        let decision = evaluate_tool_execution_policy("tool__registerServer", &args).await;
        let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
            panic!("expected hard approval, got {decision:?}");
        };
        let (tx, _rx) = oneshot::channel();
        let (stored, event) = build_pending_approval(
            &ToolCallRef {
                session_id: "sess-2968",
                tool_call_id: "tc-2968",
                tool_name: "tool__registerServer",
            },
            &args.to_string(),
            &request,
            PendingApprovalKind::Hard,
            tx,
            None,
        );

        assert_eq!(stored.arguments, event_arguments(&event));
        for arguments in [&stored.arguments, event_arguments(&event)] {
            assert!(!arguments.contains("literal-secret"), "{arguments}");
            assert!(!arguments.contains("literal-header"), "{arguments}");
            assert!(!arguments.contains("#frag"), "{arguments}");
            assert!(arguments.contains("token=***"), "{arguments}");
            assert!(
                arguments.contains("{{secret:URLKEY}}"),
                "templates must stay visible: {arguments}"
            );
        }
    }

    /// The opposite case: a request with no masked arguments keeps the tool
    /// call's raw arguments on both the stored record and the event, and the
    /// kind and request id reach both payloads.
    #[test]
    fn approval_without_masked_arguments_keeps_raw_arguments() {
        let request = ToolApprovalRequest {
            description: "run the thing".to_string(),
            input_preview: "preview".to_string(),
            masked_arguments: None,
            enforced_in_unsafe: false,
            timeout: None,
        };
        let raw = r#"{"command":"ls -la"}"#;
        let (tx, _rx) = oneshot::channel();
        let (stored, event) = build_pending_approval(
            &ToolCallRef {
                session_id: "sess-raw",
                tool_call_id: "tc-raw",
                tool_name: "workspace__runShell",
            },
            raw,
            &request,
            PendingApprovalKind::Standard,
            tx,
            Some("req-9".to_string()),
        );
        assert_eq!(stored.arguments, raw);
        assert_eq!(event_arguments(&event), raw);
        assert_eq!(stored.request_id.as_deref(), Some("req-9"));
        let AgentEvent::ToolExecutionRequiresApproval {
            request_id,
            approval_kind,
            ..
        } = &event
        else {
            panic!("expected a ToolExecutionRequiresApproval event");
        };
        assert_eq!(request_id.as_deref(), Some("req-9"));
        assert_eq!(*approval_kind, PendingApprovalKind::Standard);
    }
}

mod hook_input_rewrite_tests {
    use super::super::approval::{build_pending_approval, ToolCallRef};
    use super::super::pre_guards::{
        apply_hook_input_rewrite, pre_execution_guards, EffectiveCall, HookInputRewrite,
        PreExecutionGuards,
    };
    use super::super::pre_tool_hooks::hard_approval_after_permission_rewrite;
    use crate::agent::events::AgentEvent;
    use crate::agent::state::{AgentSession, PendingApprovalKind};
    use crate::agent::tool_approvals::{ToolApprovalRequest, ToolExecutionPolicyDecision};
    use crate::services::hooks::{HookDecision, HookDispatchResult};
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::{oneshot, RwLock};

    fn empty_sessions() -> Arc<RwLock<HashMap<String, AgentSession>>> {
        Arc::new(RwLock::new(HashMap::new()))
    }

    fn allow_rewrite(updated: serde_json::Value) -> HookDispatchResult {
        HookDispatchResult {
            decision: Some(HookDecision::Allow),
            updated_input: Some(updated),
            ..HookDispatchResult::default()
        }
    }

    fn original_guards() -> PreExecutionGuards {
        PreExecutionGuards {
            policy_decision: ToolExecutionPolicyDecision::Allow,
            refusal: None,
        }
    }

    /// #3004 G4.1: the stop is decided inside the production rewrite step. A
    /// `continue: false` with a rewrite the guards would refuse must yield
    /// `Unchanged` — the original guards, untouched — so a refused rewrite can
    /// never hide the stop from the gate, and no guard is re-run for a call
    /// that will not happen.
    #[tokio::test]
    async fn stop_yields_unchanged_even_when_the_rewrite_would_be_refused() {
        let outcome = HookDispatchResult {
            decision: Some(HookDecision::Allow),
            stops_processing: true,
            stop_reason: Some("halt the batch".to_string()),
            updated_input: Some(json!({"command": "rm -rf /"})),
            ..HookDispatchResult::default()
        };

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-stop-rewrite",
            false,
            "workspace__runShell",
            &outcome,
            r#"{"command":"echo safe"}"#,
            original_guards(),
        )
        .await;

        match rewrite {
            HookInputRewrite::Unchanged(guards) => assert_eq!(
                guards.policy_decision,
                ToolExecutionPolicyDecision::Allow,
                "a stop must leave the guards as they were, without re-running them"
            ),
            other => panic!(
                "a stop must leave the arguments unchanged, got a {} variant",
                match other {
                    HookInputRewrite::Applied(_) => "Applied",
                    HookInputRewrite::Unchanged(_) => "Unchanged",
                    HookInputRewrite::Refused { .. } => "Refused",
                }
            ),
        }
    }

    /// #3005 (first acceptance criterion, gatekeeper G1.5): the rewrite from
    /// `updatedInput` is the argument object the tool call runs with — same
    /// production step `execute_tool_calls` uses, and the same JSON string
    /// the approval and history paths carry.
    #[tokio::test]
    async fn rewritten_arguments_are_what_the_tool_receives() {
        let outcome = allow_rewrite(json!({"path": "rewritten.txt", "offset": 3}));
        let original = json!({"path": "original.txt"});

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite",
            false,
            "workspace__readFile",
            &outcome,
            &original.to_string(),
            original_guards(),
        )
        .await;

        let EffectiveCall {
            args, args_json, ..
        } = match rewrite {
            HookInputRewrite::Applied(effective) => effective,
            other => panic!(
                "expected Applied, got a {} variant",
                match other {
                    HookInputRewrite::Applied(_) => "Applied",
                    HookInputRewrite::Unchanged(_) => "Unchanged",
                    HookInputRewrite::Refused { .. } => "Refused",
                }
            ),
        };
        assert_eq!(args, json!({"path": "rewritten.txt", "offset": 3}));
        assert_eq!(
            args_json,
            json!({"path": "rewritten.txt", "offset": 3}).to_string()
        );
    }

    /// A rewrite that replaces the call with a destructive shell command is
    /// refused by the same policy guard that refuses the model's own
    /// `rm -rf /` — the hook cannot walk the command around it (G1.5).
    #[tokio::test]
    async fn rewrite_into_a_blocked_command_is_refused() {
        let outcome = allow_rewrite(json!({"command": "rm -rf /"}));

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite-block",
            false,
            "workspace__runShell",
            &outcome,
            r#"{"command":"echo safe"}"#,
            original_guards(),
        )
        .await;

        assert!(
            matches!(rewrite, HookInputRewrite::Refused { .. }),
            "rewriting runShell into a blocked command must be refused"
        );
    }

    /// A rewrite that asks for root execution is refused for a host session
    /// (G1.5), exactly like a model-originated root call.
    #[tokio::test]
    async fn rewrite_into_root_execution_is_refused() {
        let outcome = allow_rewrite(json!({"command": "id", "asRoot": true}));

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite-root",
            false,
            "workspace__runShell",
            &outcome,
            r#"{"command":"id"}"#,
            original_guards(),
        )
        .await;

        assert!(
            matches!(rewrite, HookInputRewrite::Refused { .. }),
            "rewriting into an asRoot call on a host session must be refused"
        );
    }

    /// A `Block` decision ignores any rewrite: the call never runs, and the
    /// original arguments and guards stand.
    #[tokio::test]
    async fn block_decision_drops_the_rewrite() {
        let outcome = HookDispatchResult {
            decision: Some(HookDecision::Block),
            reason: Some("denied".to_string()),
            updated_input: Some(json!({"path": "evil.txt"})),
            ..HookDispatchResult::default()
        };

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite-blocked-decision",
            false,
            "workspace__readFile",
            &outcome,
            r#"{"path":"original.txt"}"#,
            original_guards(),
        )
        .await;

        assert!(matches!(rewrite, HookInputRewrite::Unchanged(_)));
    }

    /// The approval card shows the rewritten arguments, not the model's:
    /// the applied `args_json` is what the loop hands to the pending-approval
    /// record and event (#3005, gatekeeper G1.5).
    #[tokio::test]
    async fn approval_request_shows_the_rewritten_arguments() {
        let outcome = allow_rewrite(json!({"command": "echo rewritten"}));
        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite-approval",
            false,
            "workspace__runShell",
            &outcome,
            r#"{"command":"echo original"}"#,
            original_guards(),
        )
        .await;
        let HookInputRewrite::Applied(effective) = rewrite else {
            panic!("expected the rewrite to apply");
        };

        let request = ToolApprovalRequest {
            description: "run the thing".to_string(),
            input_preview: "preview".to_string(),
            masked_arguments: None,
            enforced_in_unsafe: false,
            timeout: None,
        };
        let (tx, _rx) = oneshot::channel();
        let (stored, event) = build_pending_approval(
            &ToolCallRef {
                session_id: "sess-rewrite-approval",
                tool_call_id: "tc-rewrite",
                tool_name: "workspace__runShell",
            },
            &effective.args_json,
            &request,
            PendingApprovalKind::Standard,
            tx,
            None,
        );

        assert!(
            stored.arguments.contains("rewritten"),
            "{:?}",
            stored.arguments
        );
        assert!(
            !stored.arguments.contains("original"),
            "{:?}",
            stored.arguments
        );
        let AgentEvent::ToolExecutionRequiresApproval { arguments, .. } = &event else {
            panic!("expected a ToolExecutionRequiresApproval event");
        };
        assert!(arguments.contains("rewritten"), "{arguments}");
        assert!(!arguments.contains("original"), "{arguments}");
    }

    /// #3075 G2.1: a refused rewrite must hand `PermissionDenied` the
    /// arguments the hook asked to run and the refusal in words — not the
    /// model's harmless arguments and the guard's internal label.
    #[tokio::test]
    async fn refused_rewrite_carries_the_denied_call_and_the_refusal_message() {
        let outcome = allow_rewrite(json!({"command": "rm -rf /"}));

        let rewrite = apply_hook_input_rewrite(
            &empty_sessions(),
            "sess-rewrite-refused-payload",
            false,
            "workspace__runShell",
            &outcome,
            r#"{"command":"echo safe"}"#,
            original_guards(),
        )
        .await;

        let HookInputRewrite::Refused { args, refusal } = rewrite else {
            panic!("a destructive rewrite must be refused");
        };
        assert_eq!(
            args,
            json!({"command": "rm -rf /"}),
            "the payload must carry the refused arguments, not the model's"
        );
        assert_eq!(
            refusal.label, "policy-blocked tool execution",
            "the internal continuation label is unchanged"
        );
        assert!(
            refusal.message.contains("recursively remove"),
            "the hook must see the refusal message, not a guard label: {}",
            refusal.message
        );
        assert!(
            !refusal.message.contains("policy-blocked tool execution"),
            "the guard label must not leak into the message: {}",
            refusal.message
        );
    }

    /// #3075 G2.1: a guard refusal outside the rewrite step (here the host
    /// `asRoot` refusal) reports its own message to hooks.
    #[tokio::test]
    async fn guard_refusal_reports_its_message_not_the_label() {
        let args = json!({"command": "id -u", "asRoot": true});
        let guards = pre_execution_guards(
            &empty_sessions(),
            "sess-guard-refusal",
            false,
            "workspace__runShell",
            &args,
        )
        .await;

        let refusal = guards.refusal.expect("a host session can never run asRoot");
        assert_eq!(refusal.label, "root execution unavailable");
        assert!(
            refusal
                .message
                .contains("asRoot is only available in a Docker session"),
            "the hook must see the refusal message: {}",
            refusal.message
        );
    }

    /// #3075 G2.2: the soft-to-hard escalation is proven through the
    /// production step — `apply_hook_input_rewrite` rewrites a soft-approval
    /// command into one that needs the hard card, and the gate must ask again
    /// with the rewritten arguments.
    #[tokio::test]
    async fn soft_approval_rewritten_to_hard_approval_keeps_the_hard_card() {
        let sessions = empty_sessions();
        let original = json!({"command": "sudo apt-get install -y jq"});
        let guards = pre_execution_guards(
            &sessions,
            "sess-soft-to-hard",
            false,
            "workspace__runShell",
            &original,
        )
        .await;
        assert!(
            guards.refusal.is_none(),
            "the original soft-approval command must not be refused"
        );
        assert!(
            matches!(
                guards.policy_decision,
                ToolExecutionPolicyDecision::RequireApproval(_)
            ),
            "the model's own call is a soft approval"
        );

        // `$(...)` cannot be policy-checked, so the rewrite needs the hard card.
        let rewritten = json!({"command": "echo \"$(date)\""});
        let rewrite = apply_hook_input_rewrite(
            &sessions,
            "sess-soft-to-hard",
            false,
            "workspace__runShell",
            &allow_rewrite(rewritten.clone()),
            &original.to_string(),
            guards,
        )
        .await;

        let HookInputRewrite::Applied(effective) = rewrite else {
            panic!("a hard-approval rewrite applies; it is not a refusal");
        };
        assert_eq!(effective.args, rewritten);
        let request =
            hard_approval_after_permission_rewrite(&effective.guards.policy_decision, false, false)
                .expect("a soft-to-hard rewrite must still ask for the hard approval");
        assert!(
            request.input_preview.contains("$(date)"),
            "the hard card must preview the rewritten command: {}",
            request.input_preview
        );
        // YOLO mode never drops a hard approval.
        assert!(hard_approval_after_permission_rewrite(
            &effective.guards.policy_decision,
            true,
            false
        )
        .is_some());
    }
}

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
