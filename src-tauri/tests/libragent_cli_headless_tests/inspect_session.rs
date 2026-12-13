// --inspect-session digest and drill-down tests (#3439).
use super::harness::*;

// ---------------------------------------------------------------------------
// `--inspect-session` (#2874): read-only digest and single-turn drill-down.
// The fixture writes every row through the production writer (migrations +
// repositories), so inspect reads exactly the persisted JSON formats (#2877
// G1.2).
// ---------------------------------------------------------------------------

fn inspect_args(
    session_id: &str,
    turn: Option<usize>,
    message: Option<String>,
    output_format: OutputFormat,
) -> tauri_mcp_agent_lib::headless::cli::InspectSessionArgs {
    tauri_mcp_agent_lib::headless::cli::InspectSessionArgs {
        session_id: session_id.to_string(),
        turn,
        message,
        output_format,
    }
}

fn inspect_text(text: &str) -> Vec<MCPContent> {
    vec![MCPContent::Text {
        text: text.to_string(),
    }]
}

fn inspect_message(
    id: &str,
    session_id: &str,
    role: &str,
    content: Vec<MCPContent>,
    created_at: i64,
) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: role.to_string(),
        content,
        tool_calls: None,
        tool_call_id: None,
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at,
        updated_at: created_at,
        source: None,
        error: None,
        metadata: None,
    }
}

/// A profile database holding one inspectable session (`s-main`), one forked
/// session (`s-fork`, forked from `s-main`), and a foreign session
/// (`s-other`) whose messages must never leak into the digest. Sessions go
/// through `SqliteSessionRepository` and messages through
/// `SqliteMessageRepository`, so `content` lands as the JSON of
/// `Vec<MCPContent>` and tool failures as the `{"toolError":true}` error
/// envelope exactly as production persists them.
async fn profile_db_for_inspect(db_path: &std::path::Path) {
    let db = init_ephemeral_database(db_path).await.unwrap();
    let sessions = SqliteSessionRepository::new(db.clone());
    for (id, status, reason, workspace, forked_from) in [
        ("s-main", SessionStatus::Idle, None, "/ws/main", None),
        (
            "s-fork",
            SessionStatus::Paused,
            Some("user-stop"),
            "/ws/fork",
            Some("s-main"),
        ),
        ("s-other", SessionStatus::Idle, None, "/ws/other", None),
    ] {
        sessions
            .upsert_session(&SessionMetadata {
                id: id.to_string(),
                status,
                status_reason: reason.map(str::to_string),
                workspace_override: Some(workspace.to_string()),
                forked_from: forked_from.map(str::to_string),
                created_at: 100,
                updated_at: 900,
                ..session_template()
            })
            .await
            .unwrap();
    }

    // a-1 carries two tool calls: call-1 fails (toolError envelope), call-2
    // succeeds with only structuredContent — a non-null error column that
    // must NOT be reported as an error (G1.1). Both bodies are long enough
    // that the digest preview truncates their marker tails.
    let long_content = format!(
        "lorem ipsum {} FULL_BODY_MARKER_ZX9 tail",
        "lorem ".repeat(40)
    );
    let tool_body = format!("ls output {} TOOL_BODY_MARKER_Q7", "out ".repeat(60));
    let messages = tauri_mcp_agent_lib::repositories::SqliteMessageRepository::new(db.clone());
    let mut a_1 = inspect_message(
        "a-1",
        "s-main",
        "assistant",
        inspect_text(&long_content),
        900,
    );
    a_1.tool_calls = Some(vec![
        ToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "exec_command".to_string(),
                arguments: r#"{"command":"ls -la"}"#.to_string(),
            },
        },
        ToolCall {
            id: "call-2".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "read_file".to_string(),
                arguments: r#"{"path":"README.md"}"#.to_string(),
            },
        },
    ]);
    let mut t_1 = inspect_message(
        "t-1",
        "s-main",
        "tool",
        inspect_text("command failed: no such file"),
        901,
    );
    t_1.tool_call_id = Some("call-1".to_string());
    t_1.metadata = Some(json!({"toolError": true}));
    let mut t_2 = inspect_message("t-2", "s-main", "tool", inspect_text(&tool_body), 902);
    t_2.tool_call_id = Some("call-2".to_string());
    t_2.metadata = Some(json!({"structuredContent": {"count": 2}}));
    for message in [
        inspect_message("m-1", "s-main", "user", inspect_text("hello world"), 500),
        inspect_message("m-2", "s-main", "user", inspect_text("second prompt"), 600),
        a_1,
        t_1,
        t_2,
        inspect_message("f-1", "s-fork", "user", inspect_text("forked msg"), 700),
        inspect_message("o-1", "s-other", "user", inspect_text("foreign msg"), 800),
    ] {
        messages.insert(&message).await.unwrap();
    }
    drop(db);
}

#[tokio::test]
async fn inspect_session_digest_summarizes_without_full_bodies() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", None, None, OutputFormat::Json),
        &db_path,
        &mut out,
        &mut err,
    );

    assert_eq!(code, exit_codes::SUCCESS);
    assert!(err.is_empty());
    let digest: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(digest["type"], "session-digest");
    assert_eq!(digest["session"]["id"], "s-main");
    assert!(digest["session"]["forkedFrom"].is_null());
    // Only s-main's five messages, in persisted order.
    let turns = digest["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 5);
    assert_eq!(turns[0]["messageId"], "m-1");
    assert_eq!(turns[4]["messageId"], "t-2");
    // Plain text previews, not the persisted JSON wrapper.
    assert_eq!(turns[0]["contentPreview"], "hello world");
    let assistant = &turns[2];
    assert_eq!(assistant["role"], "assistant");
    let preview = assistant["contentPreview"].as_str().unwrap();
    assert!(preview.starts_with("lorem ipsum"), "{preview}");
    assert!(
        preview.chars().count() <= 121,
        "preview too long: {preview}"
    );
    assert!(preview.ends_with('…'));
    // Failed call reports the tool's error text; the structuredContent-only
    // success is not an error even though its error column is non-null.
    let calls = assistant["toolCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["toolCallId"], "call-1");
    assert_eq!(calls[0]["toolName"], "exec_command");
    assert_eq!(calls[0]["isError"], true);
    assert_eq!(calls[0]["errorPreview"], "command failed: no such file");
    assert_eq!(calls[1]["toolCallId"], "call-2");
    assert_eq!(calls[1]["isError"], false);
    assert!(calls[1]["errorPreview"].is_null());
    // Previews drop the tails: no full bodies anywhere in a digest.
    let json = String::from_utf8(out).unwrap();
    assert!(
        !json.contains("FULL_BODY_MARKER_ZX9"),
        "digest leaked full body"
    );
    assert!(
        !json.contains("TOOL_BODY_MARKER_Q7"),
        "digest leaked tool result body"
    );
}

#[tokio::test]
async fn inspect_session_digest_text_lists_turns_and_tools() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", None, None, OutputFormat::Text),
        &db_path,
        &mut out,
        &mut err,
    );

    assert_eq!(code, exit_codes::SUCCESS);
    assert!(err.is_empty());
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("session s-main"), "{text}");
    assert!(text.contains("turns: 5"), "{text}");
    assert!(text.contains("[2] assistant"), "{text}");
    assert!(
        text.contains("tools=[exec_command(error), read_file(ok)]"),
        "{text}"
    );
}

#[tokio::test]
async fn inspect_session_turn_detail_by_index_and_message_id_match() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;

    let (mut out_by_turn, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", Some(2), None, OutputFormat::Json),
        &db_path,
        &mut out_by_turn,
        &mut err,
    );
    assert_eq!(code, exit_codes::SUCCESS);
    assert!(err.is_empty());

    let (mut out_by_id, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", None, Some("a-1".to_string()), OutputFormat::Json),
        &db_path,
        &mut out_by_id,
        &mut err,
    );
    assert_eq!(code, exit_codes::SUCCESS);
    assert!(err.is_empty());
    assert_eq!(out_by_turn, out_by_id, "--turn and --message must agree");

    let detail: Value = serde_json::from_slice(&out_by_turn).unwrap();
    assert_eq!(detail["type"], "session-turn");
    assert_eq!(detail["turnIndex"], 2);
    assert_eq!(detail["session"]["id"], "s-main");
    let message = &detail["message"];
    assert_eq!(message["messageId"], "a-1");
    assert_eq!(message["role"], "assistant");
    // Detail carries the decoded full content and full tool bodies.
    let content = message["content"].as_str().unwrap();
    assert!(content.starts_with("lorem ipsum"), "{content}");
    assert!(content.contains("FULL_BODY_MARKER_ZX9"));
    assert!(message["error"].is_null());
    let calls = message["toolCalls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["arguments"], r#"{"command":"ls -la"}"#);
    assert_eq!(calls[0]["result"], "command failed: no such file");
    assert_eq!(calls[0]["isError"], true);
    assert_eq!(calls[1]["arguments"], r#"{"path":"README.md"}"#);
    assert!(calls[1]["result"]
        .as_str()
        .unwrap()
        .contains("TOOL_BODY_MARKER_Q7"));
    assert_eq!(calls[1]["isError"], false);
}

#[tokio::test]
async fn inspect_session_reports_forked_from() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-fork", None, None, OutputFormat::Text),
        &db_path,
        &mut out,
        &mut err,
    );

    assert_eq!(code, exit_codes::SUCCESS);
    assert!(err.is_empty());
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("forkedFrom: s-main"), "{text}");
    assert!(text.contains("statusReason: user-stop"), "{text}");
}

/// A profile DB whose `sessions` table predates the forked_from migration
/// (no such column) must still inspect cleanly with `forkedFrom: null`
/// instead of failing (#2877 G2.2).
#[tokio::test]
async fn inspect_session_degrades_on_legacy_schema_without_forked_from() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute("ALTER TABLE sessions DROP COLUMN forked_from", [])
            .unwrap();
    }

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", None, None, OutputFormat::Json),
        &db_path,
        &mut out,
        &mut err,
    );

    assert_eq!(
        code,
        exit_codes::SUCCESS,
        "legacy schema must inspect cleanly: {}",
        String::from_utf8_lossy(&err)
    );
    assert!(err.is_empty());
    let digest: Value = serde_json::from_slice(&out).unwrap();
    assert!(digest["session"]["forkedFrom"].is_null());
    assert_eq!(digest["turns"].as_array().unwrap().len(), 5);
}

#[tokio::test]
async fn inspect_session_errors_exit_one() {
    use tauri_mcp_agent_lib::headless::run_inspect_session;
    let db_dir = TempDir::new().unwrap();
    let db_path = db_dir.path().join("profile.db");
    profile_db_for_inspect(&db_path).await;

    // Unknown session.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-ghost", None, None, OutputFormat::Json),
        &db_path,
        &mut out,
        &mut err,
    );
    assert_eq!(code, exit_codes::ERROR);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("session 's-ghost' not found"));

    // Message index out of range.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", Some(9), None, OutputFormat::Json),
        &db_path,
        &mut out,
        &mut err,
    );
    assert_eq!(code, exit_codes::ERROR);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("turn 9 out of range"));

    // Unknown message id.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args(
            "s-main",
            None,
            Some("m-ghost".to_string()),
            OutputFormat::Json,
        ),
        &db_path,
        &mut out,
        &mut err,
    );
    assert_eq!(code, exit_codes::ERROR);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("message 'm-ghost' not found"));

    // No profile database at all.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run_inspect_session(
        &inspect_args("s-main", None, None, OutputFormat::Json),
        &db_dir.path().join("missing.db"),
        &mut out,
        &mut err,
    );
    assert_eq!(code, exit_codes::ERROR);
    assert!(out.is_empty());
    assert!(String::from_utf8_lossy(&err).contains("no profile database yet"));
}

/// #3347: a headless turn runs on a plain Tokio runtime — no Tauri app, no
/// hidden WebView. These tests start the real `libragent-cli` binary with the
/// display variables removed, so a Linux run without `DISPLAY` and
/// `WAYLAND_DISPLAY` must not panic in GTK init and must complete the turn
/// against a loopback OpenAI-compatible server. Linux only: the GTK-init
/// failure mode is Linux-specific.
#[cfg(target_os = "linux")]
mod no_webview_turn {
    use super::*;
    use std::sync::Arc;
    use warp::Filter;

    /// SSE body for one scripted reply (pattern: `sse` in
    /// `integration/rust_executor_session_tests.rs`).
    fn sse_response(chunks: &[Value]) -> warp::http::Response<String> {
        let mut body: String = chunks
            .iter()
            .map(|chunk| format!("data: {chunk}\n\n"))
            .collect();
        body.push_str("data: [DONE]\n\n");
        warp::http::Response::builder()
            .header("content-type", "text/event-stream")
            .body(body)
            .unwrap()
    }

    /// A loopback OpenAI-compatible server that answers every
    /// `POST /v1/chat/completions` with the given SSE chunks.
    async fn start_mock_provider(reply_chunks: Vec<Value>) -> String {
        let chunks = Arc::new(reply_chunks);
        let served = chunks.clone();
        let route = warp::post()
            .and(warp::path!("v1" / "chat" / "completions"))
            .and(warp::body::json())
            .map(move |_body: Value| sse_response(&served));
        let (addr, server) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
        tokio::spawn(server);
        format!("http://{addr}/v1")
    }

    /// One SSE chunk pair for a plain text reply (pattern: `text_reply` in
    /// `integration/rust_executor_session_tests.rs`).
    fn text_reply_chunks(text: &str) -> Vec<Value> {
        vec![
            json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}}),
        ]
    }

    /// One SSE chunk pair where the model calls `ui__askUser` with valid
    /// arguments (schema: `mcp/builtin/ui/ask_user.rs`).
    fn ask_user_tool_call_chunks() -> Vec<Value> {
        vec![
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_ask_1","function":{"name":"ui__askUser","arguments":"{\"questions\":[{\"id\":\"q1\",\"question\":\"Proceed?\"}]}"}}]},"finish_reason":"tool_calls"}]}),
            json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":8,"total_tokens":20}}),
        ]
    }

    /// The acceptance invocation of #3347: display variables removed, a
    /// fresh hermetic `HOME`, and the LLM env pointing at the loopback mock.
    ///
    /// `tokio::process::Command`: the mock server is a task on the test's
    /// single-threaded runtime, so the child must be awaited — a blocking
    /// `.output()` would starve the server until `--timeout` fires.
    fn cli_command(base_url: &str, home: &TempDir) -> tokio::process::Command {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_libragent-cli"));
        command
            .args([
                "-p",
                "hi",
                "--execution-mode",
                "yolo",
                "--timeout",
                "30",
                "--output-format",
                "json",
            ])
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("LIBRAGENT_DATA_DIR")
            .env_remove("LIBRAGENT_DB_PATH")
            .env_remove("XDG_DATA_HOME")
            .env("HOME", home.path())
            .env("LIBRAGENT_LLM_PROVIDER", "openai")
            .env("LIBRAGENT_LLM_MODEL", "m")
            .env("LIBRAGENT_LLM_API_KEY", "k")
            .env("LIBRAGENT_LLM_BASE_URL", base_url);
        command
    }

    /// The turn completes against the mock and prints its reply; no GTK
    /// init may happen without a display server.
    #[tokio::test]
    async fn headless_turn_completes_without_display_or_webview() {
        let base_url = start_mock_provider(text_reply_chunks("mock reply from the loopback")).await;
        let home = TempDir::new().unwrap();

        let output = cli_command(&base_url, &home)
            .output()
            .await
            .expect("start libragent-cli");

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert!(
            output.status.success(),
            "libragent-cli must exit 0; stdout: {stdout}; stderr: {stderr}"
        );
        assert!(
            !stdout.contains("Failed to initialize gtk backend")
                && !stderr.contains("Failed to initialize gtk backend"),
            "no GTK init may happen without a display server; stderr: {stderr}"
        );
        // #2885: stdout carries only the `--output-format` document.
        let json_start = stdout
            .find('{')
            .unwrap_or_else(|| panic!("expected one JSON result on stdout; got {stdout:?}"));
        let value: Value = serde_json::from_str(stdout[json_start..].trim())
            .unwrap_or_else(|e| panic!("stdout must hold one JSON value ({e}); got {stdout:?}"));
        assert_eq!(value["status"], "completed");
        assert_eq!(value["exitCode"], 0);
        assert_eq!(
            value["result"].as_str().unwrap_or_default().trim(),
            "mock reply from the loopback"
        );
    }

    /// A real `ui__askUser` tool call from the model stops the run with
    /// exit 4 through the real tool path: the executor dispatches the
    /// builtin tool, which admits the user prompt and blocks; the monitor
    /// sees the pending prompt and stops. The in-process test
    /// `headless_stops_with_exit_code_4_on_user_question_or_secret` only
    /// proves the `admit_user_prompt` seam, not this path (#3347).
    #[tokio::test]
    async fn headless_turn_exits_4_on_real_ui_askUser_tool_call() {
        let base_url = start_mock_provider(ask_user_tool_call_chunks()).await;
        let home = TempDir::new().unwrap();

        let output = cli_command(&base_url, &home)
            .output()
            .await
            .expect("start libragent-cli");

        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        assert_eq!(
            output.status.code(),
            Some(exit_codes::QUESTION_REQUIRED),
            "a ui__askUser tool call must stop with exit 4; stdout: {stdout}; stderr: {stderr}"
        );
        // The exit code alone could come from any failure: the JSON result
        // must carry the blocked-on-a-question payload itself.
        let json_start = stdout
            .find('{')
            .unwrap_or_else(|| panic!("expected one JSON result on stdout; got {stdout:?}"));
        let value: Value = serde_json::from_str(stdout[json_start..].trim())
            .unwrap_or_else(|e| panic!("stdout must hold one JSON value ({e}); got {stdout:?}"));
        assert_eq!(value["status"], "blocked");
        assert_eq!(value["reason"], "question");
    }
}
