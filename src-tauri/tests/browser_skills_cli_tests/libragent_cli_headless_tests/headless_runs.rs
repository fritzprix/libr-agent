// Headless run lifecycle tests (#3439): CLI matrix, text/stream-json output,
// approval and question stops, timeout/interrupt codes, concurrency.
use super::harness::*;

fn svec(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| (*s).to_string()).collect()
}

fn make_tool_result_message(session_id: &str, id: &str, tool_call_id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "tool".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: Some(tool_call_id.to_string()),
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 1001,
        updated_at: 1001,
        source: None,
        error: None,
        metadata: None,
    }
}

#[test]
fn cli_mode_selection_and_validation_matrix() {
    let tty = TtyState {
        stdin_is_tty: true,
        stdout_is_tty: true,
    };
    let non_tty = TtyState {
        stdin_is_tty: false,
        stdout_is_tty: false,
    };

    // 1. -p / --prompt selects headless even on a TTY
    let cmd = parse_cli(&svec(&["-p", "check status"]), tty, None).unwrap();
    assert!(matches!(cmd, CliCommand::Headless(_)));

    // 2. Piped stdin without -p selects headless
    let cmd = parse_cli(&svec(&[]), non_tty, Some("piped task\n")).unwrap();
    match cmd {
        CliCommand::Headless(h) => assert_eq!(h.prompt, "piped task"),
        other => panic!("expected Headless, got {other:?}"),
    }

    // 3. No TTY and no prompt is a usage error (exit code 2); no auto-headless
    let err = parse_cli(&svec(&[]), non_tty, None).unwrap_err();
    assert_eq!(err.exit_code(), exit_codes::USAGE_ERROR);

    // 4. Positional prompt when stdin/stdout is not a TTY is a usage error (exit code 2)
    let err = parse_cli(&svec(&["positional prompt"]), non_tty, Some("piped")).unwrap_err();
    assert_eq!(err.exit_code(), exit_codes::USAGE_ERROR);

    // 5. --hook is rejected with usage error (exit code 2)
    let err = parse_cli(&svec(&["--hook", "my-hook", "-p", "hi"]), tty, None).unwrap_err();
    assert_eq!(err.exit_code(), exit_codes::USAGE_ERROR);
    let err_eq = parse_cli(&svec(&["--hook=my-hook", "-p", "hi"]), tty, None).unwrap_err();
    assert_eq!(err_eq.exit_code(), exit_codes::USAGE_ERROR);
}

#[tokio::test]
async fn headless_text_and_stream_json_trace_and_ephemeral_isolation() {
    let shared_dir = TempDir::new().unwrap();
    let workspace_dir = TempDir::new().unwrap();
    let shared_db_path = shared_dir.path().join("shared_profile.db");

    // Seed shared profile DB with settings, an assistant, and an existing GUI session.
    let shared_db = init_ephemeral_database(&shared_db_path).await.unwrap();
    let shared_settings = SqliteSettingsRepository::new(shared_db.clone());
    let shared_assistants = SqliteAssistantRepository::new(shared_db.clone());
    let shared_sessions = SqliteSessionRepository::new(shared_db.clone());

    shared_settings
        .set(
            "preferredModel",
            json!({ "provider": "anthropic", "model": "claude-3-7-sonnet" }),
        )
        .await
        .unwrap();

    shared_assistants
        .create_assistant(
            "asst-reviewer".to_string(),
            "Code Reviewer".to_string(),
            json!({
                "name": "Code Reviewer",
                "systemPrompt": "You review diffs concisely."
            })
            .to_string(),
        )
        .await
        .unwrap();

    let gui_session = SessionMetadata {
        id: "gui-session-1".to_string(),
        name: Some("Existing GUI Session".to_string()),
        status: SessionStatus::Idle,
        model: "claude-3-7-sonnet".to_string(),
        provider: "anthropic".to_string(),
        assistant_id: Some("asst-reviewer".to_string()),
        parent_session_id: None,
        lineage_id: Some("gui-session-1".to_string()),
        depth: Some(0),
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 100,
        updated_at: 100,
        last_viewed_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        last_message_at: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation: WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    };
    shared_sessions.upsert_session(&gui_session).await.unwrap();

    // Run 1: `--output-format text` inheriting profile settings and assistant by name
    let mut text_args = default_headless_args("review main.rs", workspace_dir.path());
    text_args.assistant = Some("code reviewer".to_string());
    text_args.output_format = OutputFormat::Text;

    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&shared_db_path), &text_args)
        .await
        .expect("bootstrap ephemeral headless runtime");

    assert_eq!(runtime.resolved.model, "claude-3-7-sonnet");
    assert_eq!(runtime.resolved.provider, "anthropic");
    assert_eq!(
        runtime.resolved.assistant_id.as_deref(),
        Some("asst-reviewer")
    );
    assert_eq!(runtime.resolved.execution_mode, ExecutionMode::Normal);

    // Ephemeral DB must NOT contain the shared GUI session
    let ephemeral_sessions = runtime.session_repo.get_all_sessions().await.unwrap();
    assert_eq!(ephemeral_sessions.len(), 1);
    assert_eq!(ephemeral_sessions[0].id, runtime.session_id);

    let ephemeral_dir_path = runtime.env.temp_dir.path().to_path_buf();
    let (_interrupt_tx, interrupt_rx) = watch::channel(None);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let payload = runtime
        .run_with_driver(
            &text_args,
            interrupt_rx,
            |session_id, _repo, active_sessions, _resolved| async move {
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                    session.messages.write().await.push(make_assistant_message(
                        &session_id,
                        "msg-final",
                        "LGTM: no issues found.",
                        None,
                    ));
                    session.metadata.status = SessionStatus::Idle;
                }
                Ok(())
            },
            &mut stdout,
            &mut stderr,
        )
        .await;

    assert_eq!(payload.exit_code, exit_codes::SUCCESS);
    assert_eq!(payload.status, HeadlessStatus::Completed);
    assert_eq!(
        String::from_utf8(stdout).unwrap(),
        "LGTM: no issues found.\n"
    );
    assert!(stderr.is_empty());
    assert!(
        !ephemeral_dir_path.exists(),
        "ephemeral temp dir must be cleaned up when run finishes"
    );

    // #2860: the finished fresh run wrote back exactly one new session row;
    // the GUI's own session is untouched.
    let remaining_shared = shared_sessions.get_all_sessions().await.unwrap();
    assert_eq!(remaining_shared.len(), 2);
    let ids: Vec<&str> = remaining_shared.iter().map(|s| s.id.as_str()).collect();
    assert!(
        ids.contains(&"gui-session-1"),
        "gui-session-1 survives: {ids:?}"
    );
    assert!(
        ids.contains(&payload.session_id.as_str()),
        "run 1 wrote back its session: {ids:?}"
    );
    assert!(payload.session_id.starts_with("headless-"));
    assert_eq!(payload.forked_from, None);

    // Run 2: `--output-format stream-json` produces full NDJSON trace (`init`, `message`, `tool_use`, `tool_result`, `result`)
    let mut stream_args = default_headless_args("run check", workspace_dir.path());
    stream_args.output_format = OutputFormat::StreamJson;

    let runtime2 = EphemeralHeadlessRuntime::bootstrap(Some(&shared_db_path), &stream_args)
        .await
        .unwrap();
    let (_interrupt_tx2, interrupt_rx2) = watch::channel(None);
    let mut stream_stdout = Vec::new();
    let mut stream_stderr = Vec::new();

    let payload2 = runtime2
        .run_with_driver(
            &stream_args,
            interrupt_rx2,
            |session_id, _repo, active_sessions, _resolved| async move {
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                    session.messages.write().await.push(make_assistant_message(
                        &session_id,
                        "msg-tool-call",
                        "Checking files...",
                        Some(vec![ToolCall {
                            id: "call_read_1".to_string(),
                            r#type: "function".to_string(),
                            function: ToolCallFunction {
                                name: "workspace__readFile".to_string(),
                                arguments: r#"{"path":"README.md"}"#.to_string(),
                            },
                        }]),
                    ));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    let mut msgs = session.messages.write().await;
                    msgs.push(make_tool_result_message(
                        &session_id,
                        "msg-tool-res",
                        "call_read_1",
                        "# Project Title",
                    ));
                    msgs.push(make_assistant_message(
                        &session_id,
                        "msg-done",
                        "Read README.md successfully.",
                        None,
                    ));
                    drop(msgs);
                    session.metadata.status = SessionStatus::Idle;
                }
                Ok(())
            },
            &mut stream_stdout,
            &mut stream_stderr,
        )
        .await;

    assert_eq!(payload2.exit_code, exit_codes::SUCCESS);
    let output_str = String::from_utf8(stream_stdout).unwrap();
    let lines: Vec<Value> = output_str
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).expect("valid NDJSON line"))
        .collect();

    let event_types: Vec<&str> = lines.iter().map(|v| v["type"].as_str().unwrap()).collect();
    assert_eq!(event_types.first(), Some(&"init"));
    assert!(event_types.contains(&"message"));
    assert!(event_types.contains(&"tool_use"));
    assert!(event_types.contains(&"tool_result"));
    assert_eq!(event_types.last(), Some(&"result"));

    let last = lines.last().unwrap();
    assert_eq!(last["status"], "completed");
    assert_eq!(last["result"], "Read README.md successfully.");
    assert_eq!(last["exitCode"], 0);
    assert_eq!(last["sessionId"], payload2.session_id.as_str());

    // Run 2 wrote back its own new session too (#2860).
    let after_both = shared_sessions.get_all_sessions().await.unwrap();
    assert_eq!(after_both.len(), 3);
    assert!(after_both.iter().any(|s| s.id == payload2.session_id));
}

#[tokio::test]
async fn headless_default_mode_stops_with_exit_code_3_on_approval() {
    let workspace_dir = TempDir::new().unwrap();
    let mut args = default_headless_args("run dangerous shell command", workspace_dir.path());
    args.output_format = OutputFormat::Json;

    let runtime = EphemeralHeadlessRuntime::bootstrap(None, &args)
        .await
        .unwrap();
    // Default execution mode must be Normal (never skipping approvals by default)
    assert_eq!(runtime.resolved.execution_mode, ExecutionMode::Normal);

    let (_interrupt_tx, interrupt_rx) = watch::channel(None);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let payload = runtime
        .run_with_driver(
            &args,
            interrupt_rx,
            |session_id, _repo, active_sessions, _resolved| async move {
                let (tx, rx) = oneshot::channel();
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                    session.pending_approvals.write().await.insert(
                        "call_shell_1".to_string(),
                        PendingApprovalData {
                            sender: tx,
                            tool_name: "workspace__runShell".to_string(),
                            arguments: r#"{"command":"git clean -fd"}"#.to_string(),
                            approval_kind: PendingApprovalKind::Standard,
                            request_id: None,
                            description: Some("Run shell command".to_string()),
                            input_preview: Some("git clean -fd".to_string()),
                        },
                    );
                }
                let _ = rx.await;
                Ok(())
            },
            &mut stdout,
            &mut stderr,
        )
        .await;

    assert_eq!(payload.exit_code, exit_codes::APPROVAL_REQUIRED);
    assert_eq!(payload.exit_code, 3);
    assert_eq!(payload.status, HeadlessStatus::Blocked);
    assert_eq!(payload.pending_approvals.len(), 1);
    assert_eq!(payload.pending_approvals[0].tool_call_id, "call_shell_1");
    assert_eq!(
        payload.pending_approvals[0].tool_name,
        "workspace__runShell"
    );
    assert_eq!(
        payload.pending_approvals[0].command_preview,
        "git clean -fd"
    );
    assert_eq!(
        payload.pending_approvals[0].approval_kind,
        PendingApprovalKind::Standard
    );

    let parsed: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(parsed["type"], "result");
    assert_eq!(parsed["status"], "blocked");
    assert_eq!(parsed["reason"], "approval");
    assert_eq!(parsed["exitCode"], 3);
    assert_eq!(parsed["pendingApprovals"][0]["toolCallId"], "call_shell_1");
}

#[tokio::test]
async fn headless_stops_with_exit_code_4_on_user_question_or_secret() {
    let workspace_dir = TempDir::new().unwrap();
    let mut args = default_headless_args("deploy to staging", workspace_dir.path());
    args.output_format = OutputFormat::Json;

    let runtime = EphemeralHeadlessRuntime::bootstrap(None, &args)
        .await
        .unwrap();
    let (_interrupt_tx, interrupt_rx) = watch::channel(None);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let payload = runtime
        .run_with_driver(
            &args,
            interrupt_rx,
            |session_id, _repo, active_sessions, _resolved| async move {
                let slot = {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                    session.pending_user_prompt.clone()
                };
                let (_req_id, rx) = admit_user_prompt(
                    &slot,
                    UserPromptPayload::Question {
                        questions: vec![UserQuestion {
                            id: "env".to_string(),
                            question: "Which staging cluster should we target?".to_string(),
                            description: None,
                            options: None,
                            multi_select: false,
                            allow_custom: true,
                        }],
                    },
                )
                .await
                .unwrap();
                let _ = rx.await;
                Ok(())
            },
            &mut stdout,
            &mut stderr,
        )
        .await;

    assert_eq!(payload.exit_code, exit_codes::QUESTION_REQUIRED);
    assert_eq!(payload.exit_code, 4);
    assert_eq!(payload.status, HeadlessStatus::Blocked);

    let parsed: Value = serde_json::from_slice(&stdout).unwrap();
    assert_eq!(parsed["type"], "result");
    assert_eq!(parsed["status"], "blocked");
    assert_eq!(parsed["reason"], "question");
    assert_eq!(parsed["exitCode"], 4);
}

#[tokio::test]
async fn headless_timeout_and_interrupt_exit_codes() {
    let workspace_dir = TempDir::new().unwrap();

    // 1. Timeout -> exit code 124
    let mut timeout_args = default_headless_args("long running task", workspace_dir.path());
    timeout_args.output_format = OutputFormat::Json;
    timeout_args.timeout_secs = Some(1);

    let runtime = EphemeralHeadlessRuntime::bootstrap(None, &timeout_args)
        .await
        .unwrap();
    let (_interrupt_tx, interrupt_rx) = watch::channel(None);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();

    let payload = runtime
        .run_with_driver(
            &timeout_args,
            interrupt_rx,
            |session_id, _repo, active_sessions, _resolved| async move {
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            },
            &mut stdout,
            &mut stderr,
        )
        .await;

    assert_eq!(payload.exit_code, exit_codes::TIMEOUT);
    assert_eq!(payload.exit_code, 124);
    assert_eq!(payload.status, HeadlessStatus::Timeout);

    // 2. SIGINT -> exit code 130
    let mut int_args = default_headless_args("interruptible task", workspace_dir.path());
    int_args.output_format = OutputFormat::Json;

    let runtime2 = EphemeralHeadlessRuntime::bootstrap(None, &int_args)
        .await
        .unwrap();
    let (interrupt_tx2, interrupt_rx2) = watch::channel(None);
    let mut stdout2 = Vec::new();
    let mut stderr2 = Vec::new();

    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = interrupt_tx2.send(Some(InterruptSignal::SigInt));
    });

    let payload2 = runtime2
        .run_with_driver(
            &int_args,
            interrupt_rx2,
            |session_id, _repo, active_sessions, _resolved| async move {
                {
                    let mut active = active_sessions.write().await;
                    let session = active.get_mut(&session_id).unwrap();
                    session.metadata.status = SessionStatus::Busy;
                }
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            },
            &mut stdout2,
            &mut stderr2,
        )
        .await;

    assert_eq!(payload2.exit_code, exit_codes::INTERRUPTED_SIGINT);
    assert_eq!(payload2.exit_code, 130);
    assert_eq!(payload2.status, HeadlessStatus::Interrupted);
}

#[tokio::test]
async fn multiple_headless_runs_execute_concurrently_without_blocking() {
    let shared_dir = TempDir::new().unwrap();
    let workspace_dir = TempDir::new().unwrap();
    let shared_db_path = shared_dir.path().join("concurrent_profile.db");

    let shared_db = init_ephemeral_database(&shared_db_path).await.unwrap();
    let shared_settings = SqliteSettingsRepository::new(shared_db.clone());
    shared_settings
        .set(
            "preferredModel",
            json!({ "provider": "openai", "model": "gpt-4o-mini" }),
        )
        .await
        .unwrap();

    let mut handles = Vec::new();
    for idx in 0..4 {
        let db_path = shared_db_path.clone();
        let ws = workspace_dir.path().to_path_buf();
        handles.push(tokio::spawn(async move {
            let args = default_headless_args(&format!("task-{idx}"), &ws);
            let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&db_path), &args)
                .await
                .expect("concurrent bootstrap");
            let (_tx, rx) = watch::channel(None);
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let expected = format!("completed-run-{idx}");
            let expected_clone = expected.clone();

            let payload = runtime
                .run_with_driver(
                    &args,
                    rx,
                    move |session_id, _repo, active_sessions, _resolved| async move {
                        {
                            let mut active = active_sessions.write().await;
                            let session = active.get_mut(&session_id).unwrap();
                            session.metadata.status = SessionStatus::Busy;
                        }
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        {
                            let mut active = active_sessions.write().await;
                            let session = active.get_mut(&session_id).unwrap();
                            session.messages.write().await.push(make_assistant_message(
                                &session_id,
                                &format!("msg-{idx}"),
                                &expected_clone,
                                None,
                            ));
                            session.metadata.status = SessionStatus::Idle;
                        }
                        Ok(())
                    },
                    &mut stdout,
                    &mut stderr,
                )
                .await;

            assert_eq!(payload.exit_code, 0);
            assert_eq!(String::from_utf8(stdout).unwrap().trim(), expected.as_str());
        }));
    }

    let mut results = HashMap::new();
    for (idx, h) in handles.into_iter().enumerate() {
        h.await.expect("concurrent headless run should succeed");
        results.insert(idx, true);
    }
    assert_eq!(results.len(), 4);

    // #2860: each of the 4 concurrent runs wrote back exactly one session
    // row through its own short write transaction.
    let shared_sessions = SqliteSessionRepository::new(shared_db);
    let written_back = shared_sessions.get_all_sessions().await.unwrap();
    assert_eq!(written_back.len(), 4);
}
