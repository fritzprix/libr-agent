// Shared harness for the libragent-cli headless test parts (#3439): the original
// single-file imports (re-exported) plus the helpers more than one part
// uses. Parts pull everything in with `use super::harness::*;`.

pub use serde_json::{json, Value};
pub use std::collections::HashMap;
pub use std::time::Duration;
pub use tauri_mcp_agent_lib::agent::state::{
    admit_user_prompt, PendingApprovalData, PendingApprovalKind, UserPromptPayload, UserQuestion,
};
pub use tauri_mcp_agent_lib::agent::types::{ToolCall, ToolCallFunction};
pub use tauri_mcp_agent_lib::execution_mode::ExecutionMode;
pub use tauri_mcp_agent_lib::headless::cli::{
    exit_codes, parse_cli, CliCommand, HeadlessArgs, OutputFormat, TtyState,
};
pub use tauri_mcp_agent_lib::headless::output::HeadlessStatus;
pub use tauri_mcp_agent_lib::headless::runner::InterruptSignal;
pub use tauri_mcp_agent_lib::headless::writeback::write_back_run;
pub use tauri_mcp_agent_lib::headless::{init_ephemeral_database, EphemeralHeadlessRuntime};
pub use tauri_mcp_agent_lib::mcp::types::MCPContent;
pub use tauri_mcp_agent_lib::models::chat::Message;
pub use tauri_mcp_agent_lib::models::workspace_isolation::{
    DockerWorkspaceConfig, WorkspaceIsolationMode,
};
pub use tauri_mcp_agent_lib::repositories::scheduled_task_repository::{
    CreateScheduledTaskParams, ScheduledTaskRepository, SqliteScheduledTaskRepository,
};
pub use tauri_mcp_agent_lib::repositories::{
    AssistantRepository, MessageRepository, SessionMetadata, SessionRepository, SessionStatus,
    SettingsRepository, SqliteAssistantRepository, SqliteSessionRepository,
    SqliteSettingsRepository,
};
pub use tauri_mcp_agent_lib::scheduled::TASK_CATEGORY_GLOBAL;
pub use tempfile::TempDir;
pub use tokio::sync::{oneshot, watch};

pub fn default_headless_args(prompt: &str, workspace: &std::path::Path) -> HeadlessArgs {
    HeadlessArgs {
        prompt: prompt.to_string(),
        cd: Some(workspace.to_path_buf()),
        assistant: None,
        model: None,
        provider: None,
        isolation: WorkspaceIsolationMode::Host,
        isolation_given: false,
        execution_mode: None,
        output_format: OutputFormat::Text,
        timeout_secs: Some(10),
        context_window: None,
        max_output_tokens: None,
        session: None,
    }
}

pub fn make_assistant_message(
    session_id: &str,
    id: &str,
    text: &str,
    tool_calls: Option<Vec<ToolCall>>,
) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "assistant".to_string(),
        content: if text.is_empty() {
            Vec::new()
        } else {
            vec![MCPContent::Text {
                text: text.to_string(),
            }]
        },
        tool_calls,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 1000,
        updated_at: 1000,
        source: None,
        error: None,
        metadata: None,
    }
}

/// Open a database file that the runtime created or migrated and apply the
/// resolved SQLCipher key when the file is encrypted (#3789). Test-created
/// plaintext files open keyless — the helper is safe for both.
pub fn open_keyed(db_path: &std::path::Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    tauri_mcp_agent_lib::lifecycle::db_crypto::apply_key_pragma_if_encrypted(&conn, db_path)
        .unwrap();
    conn
}

/// [`open_keyed`] for read-only inspection helpers.
pub fn open_keyed_read_only(db_path: &std::path::Path) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open_with_flags(
        db_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .unwrap();
    tauri_mcp_agent_lib::lifecycle::db_crypto::apply_key_pragma_if_encrypted(&conn, db_path)
        .unwrap();
    conn
}

/// Insert plain user rows into a migrated database for snapshot tests.
pub fn insert_session_messages(db_path: &std::path::Path, session_id: &str, ids: &[(&str, i64)]) {
    let conn = open_keyed(db_path);
    for (id, created) in ids {
        conn.execute(
            "INSERT INTO messages (id, session_id, role, content, created_at, updated_at) \
             VALUES (?1, ?2, 'user', '[]', ?3, ?3)",
            rusqlite::params![id, session_id, created],
        )
        .unwrap();
    }
}

pub fn count_rows(db_path: &std::path::Path, table: &str) -> i64 {
    let conn = open_keyed_read_only(db_path);
    conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
        row.get(0)
    })
    .unwrap()
}

/// A persisted session with its own workspace, used by the `--session` tests.
pub async fn seed_continuable_session(db_path: &std::path::Path, workspace: &std::path::Path) {
    let db = init_ephemeral_database(db_path).await.unwrap();
    let repo = SqliteSessionRepository::new(db.clone());
    repo.upsert_session(&SessionMetadata {
        id: "s-cont".to_string(),
        name: Some("Titled".to_string()),
        status: SessionStatus::Idle,
        model: "gpt-4o".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: Some("s-cont".to_string()),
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
        workspace_override: Some(workspace.to_string_lossy().to_string()),
        workspace_isolation: WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    })
    .await
    .unwrap();
    repo.upsert_session(&SessionMetadata {
        id: "s-other".to_string(),
        created_at: 50,
        updated_at: 50,
        ..session_template()
    })
    .await
    .unwrap();
    drop(db);

    insert_session_messages(db_path, "s-cont", &[("m-1", 500), ("m-2", 600)]);
    insert_session_messages(db_path, "s-other", &[("m-other", 700)]);
    seed_per_session_state(db_path, "s-cont", "m-1", 1);
    seed_per_session_state(db_path, "s-other", "m-other", 2);
}

/// A persisted Docker session with its own workspace and managed container
/// name, used by the #3769 write-back fork test.
pub async fn seed_docker_continuable_session(
    db_path: &std::path::Path,
    workspace: &std::path::Path,
) {
    let db = init_ephemeral_database(db_path).await.unwrap();
    let repo = SqliteSessionRepository::new(db.clone());
    repo.upsert_session(&SessionMetadata {
        id: "s-docker".to_string(),
        name: Some("Docker".to_string()),
        status: SessionStatus::Idle,
        model: "gpt-4o".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: Some("s-docker".to_string()),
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
        workspace_override: Some(workspace.to_string_lossy().to_string()),
        workspace_isolation: WorkspaceIsolationMode::Docker,
        docker_config: Some(DockerWorkspaceConfig::default().with_default_image()),
        docker_container_name: Some("libragent-session-s-docker".to_string()),
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    })
    .await
    .unwrap();
    drop(db);

    insert_session_messages(db_path, "s-docker", &[("m-1", 500), ("m-2", 600)]);
    seed_per_session_state(db_path, "s-docker", "m-1", 1);
}

/// One row per session-owned state table for one session, so the snapshot
/// keep-filters can be verified by counting rows (#2859 G1.1). The
/// `pending_queue` row references a real message (`pending_queue.message_id`
/// has a foreign key to `messages.id`).
pub fn seed_per_session_state(
    db_path: &std::path::Path,
    session_id: &str,
    message_id: &str,
    queue_seq: i64,
) {
    let conn = open_keyed(db_path);
    conn.execute(
        "INSERT INTO compact_contexts (id, session_id, to_id, summary, created_at) \
         VALUES (?1, ?2, 'to-1', 'summary', 1000)",
        rusqlite::params![format!("cc-{session_id}"), session_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO planning_goals (session_id, goal_text, status, created_at) \
         VALUES (?1, 'goal', 'active', 1000)",
        [session_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO planning_todos (session_id, content, priority, is_checked, status, \
         created_at, updated_at) VALUES (?1, 'todo', 'medium', 0, 'pending', 1000, 1000)",
        [session_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO planning_scratchpad (session_id, content, created_at, updated_at) \
         VALUES (?1, 'note', 1000, 1000)",
        [session_id],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO pending_queue (message_id, session_id, created_at, queue_seq) \
         VALUES (?1, ?2, 1000, ?3)",
        rusqlite::params![message_id, session_id, queue_seq],
    )
    .unwrap();
}

pub fn session_template() -> SessionMetadata {
    SessionMetadata {
        id: "template".to_string(),
        name: None,
        status: SessionStatus::Idle,
        model: "gpt-4o".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: Some(0),
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 0,
        updated_at: 0,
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
    }
}

pub fn query_i64(db_path: &std::path::Path, sql: &str) -> i64 {
    let conn = open_keyed_read_only(db_path);
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

pub fn query_strings(db_path: &std::path::Path, sql: &str) -> Vec<String> {
    let conn = open_keyed_read_only(db_path);
    let mut stmt = conn.prepare(sql).unwrap();
    stmt.query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .flatten()
        .collect()
}
