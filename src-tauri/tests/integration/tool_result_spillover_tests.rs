use crate::common;
use std::fs;

use tauri_mcp_agent_lib::agent::tools::{
    spill_oversized_tool_result_messages, tool_result_preview_content_limit_bytes,
    TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::types::{MCPContent, ServiceInfo};
use tauri_mcp_agent_lib::models::chat::{Message, MessageSource};
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, SessionMetadata, SessionRepository, SessionStatus, SqliteMessageRepository,
    SqliteSessionRepository,
};
use tauri_mcp_agent_lib::session::get_session_manager;
use tauri_mcp_agent_lib::set_message_repository;
use tokio::sync::OnceCell;

static TEST_DB: OnceCell<sea_orm::DatabaseConnection> = OnceCell::const_new();

async fn test_db() -> sea_orm::DatabaseConnection {
    TEST_DB
        .get_or_init(|| async {
            let db = common::setup_test_db_with_migrations().await;
            set_message_repository(SqliteMessageRepository::new(db.clone()));
            db
        })
        .await
        .clone()
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Spillover regression".to_string()),
        status,
        model: "gpt-5.4".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: now,
        updated_at: now,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

async fn load_persisted_message(session_id: &str) -> Message {
    let repo = SqliteMessageRepository::new(test_db().await);
    let page = repo
        .get_page(session_id, 1, 10)
        .await
        .expect("message query should succeed");
    page.items
        .into_iter()
        .next()
        .expect("expected at least one message for session")
}

fn make_tool_message(session_id: &str, tool_call_id: &str, text: &str) -> Message {
    Message {
        id: format!("message-{tool_call_id}"),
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
        created_at: 0,
        updated_at: 0,
        source: Some(MessageSource::Tool),
        error: None,
        metadata: None,
    }
}

#[test]
fn tool_result_spillover_defaults_to_16kb_and_keeps_preview_headroom() {
    assert_eq!(TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES, 16 * 1024);
    assert_eq!(
        tool_result_preview_content_limit_bytes(TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES),
        14 * 1024
    );
}

#[tokio::test]
async fn spillover_pointer_is_what_gets_persisted_to_repository() {
    let db = test_db().await;
    let repo = SqliteMessageRepository::new(db.clone());
    let session_id = format!("spillover-persist-{}", uuid::Uuid::new_v4());
    let tool_call_id = "tool_call_large_persist";
    let original_text =
        "workflow tool output ".repeat((TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES / 21) + 200);

    let session_metadata = build_session_metadata(&session_id, SessionStatus::Busy);
    let sqlite_session_repo = SqliteSessionRepository::new(db.clone());
    sqlite_session_repo
        .upsert_session(&session_metadata)
        .await
        .expect("session row should exist for message persistence");

    let original_message = Message {
        id: format!("message-{tool_call_id}"),
        session_id: session_id.clone(),
        role: "tool".to_string(),
        content: vec![
            MCPContent::Text {
                text: original_text.clone(),
            },
            MCPContent::Resource {
                resource: serde_json::json!({
                    "kind": "test-ui-resource",
                    "title": "UI payload should survive spillover"
                }),
                service_info: ServiceInfo {
                    server_name: "builtin.ui".to_string(),
                    tool_name: "reportResult".to_string(),
                    backend_type: "BuiltInRust".to_string(),
                },
            },
        ],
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
        created_at: 0,
        updated_at: 0,
        source: Some(MessageSource::Tool),
        error: None,
        metadata: None,
    };

    let processed = spill_oversized_tool_result_messages(&session_id, vec![original_message])
        .await
        .expect("spillover rewrite should succeed");
    let rewritten_message = &processed[0];

    let MCPContent::Text { text, .. } = &rewritten_message.content[0] else {
        panic!("first tool content should be pointer text");
    };
    assert!(
        text.contains("output truncated"),
        "rewritten message should contain a truncation notice"
    );
    assert!(
        text.contains("total 1 lines /"),
        "spillover notice should report total line count alongside byte size: {text}"
    );
    assert!(
        text.contains("byte preview; not line-aligned"),
        "space-separated single-line payloads should use hard byte-cut wording: {text}"
    );
    assert!(
        text.contains("readFile({\"path\":"),
        "spillover notice should tell the agent how to inspect the spillover file"
    );
    assert!(
        text.contains("Do not call `readFile({\"path\":"),
        "spillover notice should warn against rereading the saved file without a line range"
    );
    assert!(
        text.contains("raw byte cut"),
        "spillover notice should explain the preview is not line-aligned: {text}"
    );
    assert!(
        text.contains("file has 1 lines /"),
        "hard-cut notice should repeat total line count in the follow-up guidance: {text}"
    );
    assert!(
        text.contains(&original_text[..128]),
        "rewritten message should keep a preview of the original tool output"
    );
    assert!(
        text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "rewritten spillover preview should stay below the spillover threshold"
    );
    assert!(
        matches!(rewritten_message.content[1], MCPContent::Resource { .. }),
        "non-text UI content must survive the spillover rewrite unchanged"
    );

    let start = text.find('`').expect("path opening backtick") + 1;
    let end = text[start..]
        .find('`')
        .map(|offset| start + offset)
        .expect("path closing backtick");
    let relative_path = &text[start..end];

    let workspace_dir = get_session_manager()
        .expect("session manager")
        .get_session_workspace_dir_by_id(&session_id);
    let spilled_file = workspace_dir.join(relative_path);
    let spilled_text = fs::read_to_string(&spilled_file).expect("spilled file should exist");
    assert_eq!(spilled_text, original_text);

    repo.insert(rewritten_message)
        .await
        .expect("rewritten tool message should persist");
    let persisted_message = load_persisted_message(&session_id).await;
    let MCPContent::Text {
        text: persisted_text,
        ..
    } = &persisted_message.content[0]
    else {
        panic!("persisted message should keep the pointer text");
    };
    assert_eq!(
        persisted_text, text,
        "db persistence should receive the rewritten pointer text"
    );
    assert!(
        matches!(persisted_message.content[1], MCPContent::Resource { .. }),
        "db persistence must keep non-text UI content alongside the spillover pointer"
    );

    let _ = fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn tool_result_spillover_writes_large_tool_output_to_workspace_file() {
    let session_id = format!("spillover-test-{}", uuid::Uuid::new_v4());
    let original_text =
        "large tool output ".repeat((TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES / 18) + 200);

    let processed = spill_oversized_tool_result_messages(
        &session_id,
        vec![make_tool_message(
            &session_id,
            "tool_call_large",
            &original_text,
        )],
    )
    .await
    .expect("spillover should succeed");

    let message = &processed[0];
    let MCPContent::Text { text, .. } = &message.content[0] else {
        panic!("expected text content");
    };

    assert!(text.contains("output truncated"));
    assert!(text.contains(".libragent/tool-results/"));
    assert!(text.contains("readFile({\"path\":"));
    assert!(
        text.contains("total 1 lines /"),
        "spillover notice should include total line count: {text}"
    );
    assert!(
        text.contains(&original_text[..128]),
        "spillover output should preserve a visible preview"
    );
    assert!(
        text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "spillover preview should stay below the inline threshold"
    );

    let start = text.find('`').expect("path opening backtick") + 1;
    let end = text[start..]
        .find('`')
        .map(|offset| start + offset)
        .expect("path closing backtick");
    let relative_path = &text[start..end];

    let session_manager = get_session_manager().expect("session manager");
    let workspace_dir = session_manager.get_session_workspace_dir_by_id(&session_id);
    let spilled_file = workspace_dir.join(relative_path);

    let spilled_text = fs::read_to_string(&spilled_file).expect("spilled file should exist");
    assert_eq!(spilled_text, original_text);

    let _ = fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn tool_result_spillover_leaves_small_tool_output_inline() {
    let session_id = format!("spillover-test-{}", uuid::Uuid::new_v4());
    let original_text = "small tool output";

    let processed = spill_oversized_tool_result_messages(
        &session_id,
        vec![make_tool_message(
            &session_id,
            "tool_call_small",
            original_text,
        )],
    )
    .await
    .expect("small tool output should remain inline");

    let message = &processed[0];
    let MCPContent::Text { text, .. } = &message.content[0] else {
        panic!("expected text content");
    };

    assert_eq!(text, original_text);
}

#[tokio::test]
async fn tool_result_spillover_multiline_notice_includes_line_range_guidance() {
    let session_id = format!("spillover-multiline-{}", uuid::Uuid::new_v4());
    // Enough complete lines to exceed the default 16 KiB inline limit while
    // remaining newline-aligned so truncation snaps to a line boundary.
    let line = "abcdefghijklmnopqrstuvwxyz0123456789\n"; // 37 bytes
    let line_count = (TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES / line.len()) + 400;
    let original_text = line.repeat(line_count);
    let total_lines = original_text.lines().count();
    assert!(
        total_lines > 400,
        "fixture should produce hundreds of lines for range guidance"
    );
    assert!(
        original_text.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "fixture must exceed spillover threshold"
    );

    let processed = spill_oversized_tool_result_messages(
        &session_id,
        vec![make_tool_message(
            &session_id,
            "tool_call_multiline",
            &original_text,
        )],
    )
    .await
    .expect("multiline spillover should succeed");

    let message = &processed[0];
    let MCPContent::Text { text, .. } = &message.content[0] else {
        panic!("expected text content");
    };

    assert!(
        text.contains(&format!("total {total_lines} lines /")),
        "notice should report exact total line count: {text}"
    );
    assert!(
        text.contains("showing lines 1-"),
        "notice should report the inline preview line range: {text}"
    );
    assert!(
        text.contains("To read remaining lines ("),
        "notice should guide the agent through remaining line ranges: {text}"
    );
    assert!(
        text.contains("do not restart at offset 1"),
        "notice should discourage re-reading the already-shown prefix: {text}"
    );
    assert!(
        text.contains(&format!("to {total_lines})")),
        "remaining-range guidance should end at the last line: {text}"
    );
    assert!(
        text.contains(", \"offset\":") && text.contains(", \"size\": 200}"),
        "remaining-range guidance should include an explicit readFile offset/size: {text}"
    );
    assert!(
        !text.contains("Read it in chunks with `readFile"),
        "remaining-lines path must not lead with a generic start-at-offset-1 tip: {text}"
    );
    assert!(
        !text.contains("byte preview; not line-aligned"),
        "newline-aligned payloads should not use hard byte-cut wording: {text}"
    );
    assert!(
        text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "spillover preview should stay below the inline threshold"
    );

    let start = text.find('`').expect("path opening backtick") + 1;
    let end = text[start..]
        .find('`')
        .map(|offset| start + offset)
        .expect("path closing backtick");
    let relative_path = &text[start..end];

    let session_manager = get_session_manager().expect("session manager");
    let workspace_dir = session_manager.get_session_workspace_dir_by_id(&session_id);
    let spilled_file = workspace_dir.join(relative_path);
    let spilled_text = fs::read_to_string(&spilled_file).expect("spilled file should exist");
    assert_eq!(spilled_text, original_text);

    let _ = fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn tool_result_spillover_binary_like_output_advises_extraction_not_pagination() {
    let session_id = format!("spillover-binary-{}", uuid::Uuid::new_v4());
    // Control-dense payload over the inline limit → non-text spillover path.
    let chunk: String = (0u8..32)
        .filter(|b| *b != b'\t' && *b != b'\n' && *b != b'\r')
        .map(char::from)
        .collect();
    let original_text = chunk.repeat((TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES / chunk.len()) + 40);

    let processed = spill_oversized_tool_result_messages(
        &session_id,
        vec![make_tool_message(
            &session_id,
            "tool_call_binary",
            &original_text,
        )],
    )
    .await
    .expect("binary-like spillover should succeed");

    let message = &processed[0];
    let MCPContent::Text { text, .. } = &message.content[0] else {
        panic!("expected text content");
    };

    assert!(
        text.contains("large binary/non-text data"),
        "notice should classify binary-like dumps: {text}"
    );
    assert!(
        text.contains("strings") && text.contains("grep -a"),
        "notice should recommend extraction tools: {text}"
    );
    assert!(
        text.contains("Do not page through this dump"),
        "notice should discourage raw dump pagination: {text}"
    );
    assert!(
        !text.contains("To read remaining lines ("),
        "binary-like dumps must not use line-range pagination guidance: {text}"
    );
    assert!(
        text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "spillover preview should stay below the inline threshold"
    );

    let session_manager = get_session_manager().expect("session manager");
    let workspace_dir = session_manager.get_session_workspace_dir_by_id(&session_id);
    let _ = fs::remove_dir_all(workspace_dir);
}

fn oversized_line_block() -> String {
    let line = "abcdefghijklmnopqrstuvwxyz0123456789\n";
    let count = (TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES / line.len()) + 40;
    line.repeat(count)
}

fn read_file_success_text(path: &str, summary: &str, body: &str) -> String {
    format!("✓ 📄 **`{path}`** — 500 KB — {summary}\n\n```text\n{body}\n```")
}

fn paginated_read_file_summary(path: &str) -> String {
    format!(
        "lines 1-200 of 4000 (truncated to stay under the inline limit)\n\nNext chunk: workspace__readFile({{\"path\": \"{path}\", \"offset\": 201, \"size\": 200}})"
    )
}

async fn spill_tool_text(session_id: &str, tool_call_id: &str, text: &str) -> String {
    let processed = spill_oversized_tool_result_messages(
        session_id,
        vec![make_tool_message(session_id, tool_call_id, text)],
    )
    .await
    .expect("spillover should succeed");
    let MCPContent::Text { text, .. } = &processed[0].content[0] else {
        panic!("expected text content");
    };
    text.clone()
}

fn cleanup_session_workspace(session_id: &str) {
    let session_manager = get_session_manager().expect("session manager");
    let workspace_dir = session_manager.get_session_workspace_dir_by_id(session_id);
    let _ = fs::remove_dir_all(workspace_dir);
}

#[tokio::test]
async fn read_file_of_spillover_file_stays_inline_when_oversized() {
    let session_id = format!("spillover-read-exempt-{}", uuid::Uuid::new_v4());
    let path = ".libragent/tool-results/call_text-1.txt";
    let original = read_file_success_text(
        path,
        &paginated_read_file_summary(path),
        &oversized_line_block(),
    );
    assert!(
        original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "fixture must exceed the inline limit"
    );

    let text = spill_tool_text(&session_id, "tool_call_read_spillover", &original).await;

    assert_eq!(
        text, original,
        "paginated readFile of a spillover file must not be spilled again"
    );
    assert!(
        !text.contains("Full output saved to workspace file"),
        "exemption must not append another spillover notice"
    );
}

#[tokio::test]
async fn paginated_read_file_of_workspace_file_stays_inline_when_oversized() {
    let session_id = format!("spillover-read-page-{}", uuid::Uuid::new_v4());
    let path = "src/big.log";
    let original = read_file_success_text(
        path,
        &paginated_read_file_summary(path),
        &oversized_line_block(),
    );
    assert!(original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);

    let text = spill_tool_text(&session_id, "tool_call_read_page", &original).await;

    assert_eq!(
        text, original,
        "readFile already paginates; spilling it would replace the next-chunk instructions"
    );
}

#[tokio::test]
async fn complete_read_file_of_spillover_file_stays_inline_when_oversized() {
    let session_id = format!("spillover-read-complete-{}", uuid::Uuid::new_v4());
    let path = r"C:\ws\.libragent\tool-results\call_text-1.txt";
    let original = read_file_success_text(path, "complete (3 lines)", &oversized_line_block());
    assert!(original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);

    let text = spill_tool_text(&session_id, "tool_call_read_complete", &original).await;

    assert_eq!(
        text, original,
        "a readFile whose path is a spillover file must stay inline even without pagination markers"
    );
}

#[tokio::test]
async fn oversized_output_mentioning_spillover_path_still_spills() {
    let session_id = format!("spillover-mention-{}", uuid::Uuid::new_v4());
    let original = format!(
        "shell listing mentions .libragent/tool-results/call_text-1.txt\n{}",
        oversized_line_block()
    );
    assert!(original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);

    let text = spill_tool_text(&session_id, "tool_call_mention", &original).await;

    assert!(
        text.contains("output truncated"),
        "a path mention outside a readFile header must still spill: {text}"
    );
    assert!(
        text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES,
        "spilled preview should stay below the inline threshold"
    );
    assert_ne!(text, original);
    cleanup_session_workspace(&session_id);
}

#[tokio::test]
async fn read_file_header_buried_in_oversized_output_still_spills() {
    let session_id = format!("spillover-buried-{}", uuid::Uuid::new_v4());
    let buried = read_file_success_text(
        ".libragent/tool-results/call_text-1.txt",
        &paginated_read_file_summary(".libragent/tool-results/call_text-1.txt"),
        "tiny",
    );
    let original = format!("{}{}{}", "x".repeat(256), buried, oversized_line_block());
    assert!(original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);

    let text = spill_tool_text(&session_id, "tool_call_buried", &original).await;

    assert!(
        text.contains("output truncated"),
        "a readFile header past the leading prefix must not suppress spillover"
    );
    assert_ne!(text, original);
    cleanup_session_workspace(&session_id);
}

#[tokio::test]
async fn complete_read_file_of_normal_path_still_spills_when_oversized() {
    let session_id = format!("spillover-read-normal-{}", uuid::Uuid::new_v4());
    let original =
        read_file_success_text("src/big.log", "complete (3 lines)", &oversized_line_block());
    assert!(original.len() > TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);

    let text = spill_tool_text(&session_id, "tool_call_read_normal", &original).await;

    assert!(
        text.contains("output truncated"),
        "an oversized readFile that does not paginate and is not a spillover file still spills"
    );
    assert!(text.len() < TOOL_RESULT_SPILLOVER_THRESHOLD_BYTES);
    assert_ne!(text, original);
    cleanup_session_workspace(&session_id);
}
