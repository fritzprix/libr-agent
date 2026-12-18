//! #3637: handler tests for the `fork: true` path of `agent__spawnSession`.
//!
//! A fork child must be a real fork of the caller conversation: `parent_session_id`
//! and `forked_from` point at the caller, the workspace directory is shared, the
//! unfinished spawnSession tool call is dropped, `task` becomes the first user
//! message of a started workflow, and `configId`/`complexity` act as optional
//! overrides. `fork: false` or absent keeps the previous argument contract.

use std::path::PathBuf;
use std::sync::Arc;

use sea_orm::Database;
use serde_json::{json, Value};

use super::spawn::spawn_session;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::lifecycle::creation::test_support::{
    init_isolated_test_env, IsolatedTestEnv, RecordingEventDispatcher,
};
use crate::agent::types::{ToolCall, ToolCallFunction};
use crate::agent::AgentSessionManager;
use crate::mcp::builtin::agent::AgentServer;
use crate::mcp::builtin::utils::result_text;
use crate::mcp::types::{MCPContent, MCPResult};
use crate::models::chat::{Message, MessageSource};
use crate::repositories::settings_repository::SettingsRepository;
use crate::repositories::{
    AssistantRepository, MessageRepository, SessionMetadata, SessionRepository, SessionStatus,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqliteSessionRepository,
};

const CALLER: &str = "fork-caller-3637";
const CALLER_ASSISTANT: &str = "fork-caller-assistant-3637";

struct ForkHarness {
    server: AgentServer,
    manager: AgentSessionManager,
    workspace: PathBuf,
    /// Keeps the isolated test temp dir and DB alive for the test duration.
    _env: IsolatedTestEnv,
}

/// Isolated environment with a caller session that has an assistant, a
/// workspace directory, one user message, and a dangling assistant tool call
/// (the unfinished spawnSession turn a busy caller carries).
async fn harness() -> ForkHarness {
    let env = init_isolated_test_env().await;
    let db = env.db.as_ref().clone();
    crate::state::set_database_connection(db.clone());
    crate::state::set_session_repository(SqliteSessionRepository::new(db.clone()));
    crate::state::set_message_repository(SqliteMessageRepository::new(db.clone()));
    crate::state::set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
    crate::state::set_mcp_service_proxy_manager(Arc::clone(&env.proxy_manager));

    crate::state::get_assistant_repository()
        .create_assistant(
            CALLER_ASSISTANT.to_string(),
            "Caller assistant".to_string(),
            serde_json::json!({
                "systemPrompt": "caller",
                "allowedBuiltInServiceAliases": ["planning"]
            })
            .to_string(),
        )
        .await
        .expect("caller assistant row");

    let workspace =
        std::env::temp_dir().join(format!("libragent-fork-handler-{}", cuid2::create_id()));
    std::fs::create_dir_all(&workspace).expect("caller workspace");

    let session_repo = SqliteSessionRepository::new(db.clone());
    let mut caller = SessionMetadata::test_fixture(CALLER);
    caller.assistant_id = Some(CALLER_ASSISTANT.to_string());
    caller.workspace_override = Some(workspace.to_string_lossy().to_string());
    session_repo
        .upsert_session(&caller)
        .await
        .expect("caller session row");

    let msg_repo = crate::state::get_message_repository();
    let mut earlier = Message::new_user_message(
        CALLER.to_string(),
        "earlier task".to_string(),
        None,
        Some(CALLER_ASSISTANT.to_string()),
    );
    earlier.id = "caller-m1".to_string();
    let mut dangling = Message::new_user_message(CALLER.to_string(), String::new(), None, None);
    dangling.id = "caller-m2".to_string();
    dangling.role = "assistant".to_string();
    dangling.content = vec![];
    dangling.tool_calls = Some(vec![ToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "agent__spawnSession".to_string(),
            arguments: "{}".to_string(),
        },
    }]);
    msg_repo
        .insert_many(vec![earlier, dangling])
        .await
        .expect("caller messages");

    // Register the caller workspace so the shared-workspace signal resolves
    // the same way it does for a live caller session.
    if let Ok(session_manager) = crate::session::get_session_manager() {
        let _ = session_manager
            .register_session_override(CALLER, workspace.clone())
            .await;
    }

    let manager = AgentSessionManager::new(
        Arc::new(RecordingEventDispatcher::default()) as Arc<dyn AgentEventDispatcher>,
        Arc::clone(&env.proxy_manager),
        Arc::new(SqliteSessionRepository::new(db.clone())) as Arc<dyn SessionRepository>,
    );
    let server = AgentServer::new(CALLER.to_string(), Arc::new(db), Some(manager.clone()))
        .await
        .expect("server");

    ForkHarness {
        server,
        manager,
        workspace,
        _env: env,
    }
}

/// All messages of `session_id` in rowid order.
async fn messages_of(session_id: &str) -> Vec<Message> {
    let repo = crate::state::get_message_repository();
    let mut messages = Vec::new();
    let mut after: Option<i64> = None;
    loop {
        let page = repo
            .get_messages_after_rowid(session_id, after, 500)
            .await
            .expect("messages page");
        messages.extend(page.items);
        if !page.has_more {
            break;
        }
        after = page.last_row_id;
    }
    messages
}

fn message_text(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|item| match item {
            MCPContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

fn structured(result: &MCPResult) -> Value {
    result
        .structured_content
        .clone()
        .expect("a successful spawn must carry structured content")
}

fn child_id_of(result: &MCPResult) -> String {
    structured(result)["storageSessionId"]
        .as_str()
        .expect("storageSessionId")
        .to_string()
}

/// #3637 acceptance: without overrides the fork inherits the caller assistant,
/// model, provider, and workspace; it copies the caller conversation without
/// the unfinished tool call and starts with `task` as its first user message.
#[tokio::test]
async fn fork_without_overrides_inherits_caller_and_starts_with_task() {
    let _lock = crate::state::lock_test_global_state().await;
    let harness = harness().await;

    let result = spawn_session(
        &harness.server,
        json!({ "fork": true, "task": "continue the work" }),
        CALLER,
    )
    .await
    .expect("a fork spawn must not be an internal error");
    assert_ne!(result.is_error, Some(true), "{}", result_text(&result));

    let data = structured(&result);
    assert_eq!(data["status"].as_str(), Some("started"));
    assert_eq!(data["fork"].as_bool(), Some(true));
    assert_eq!(data["assistantId"].as_str(), Some(CALLER_ASSISTANT));

    let child_id = child_id_of(&result);
    let child = harness
        .manager
        .get_session(&child_id)
        .await
        .expect("get child")
        .expect("child row");
    assert_eq!(child.parent_session_id.as_deref(), Some(CALLER));
    assert_eq!(child.forked_from.as_deref(), Some(CALLER));
    assert_eq!(child.assistant_id.as_deref(), Some(CALLER_ASSISTANT));
    assert_eq!(child.model, "gpt-4");
    assert_eq!(child.provider, "openai");
    assert_eq!(
        child.workspace_override.as_deref(),
        Some(harness.workspace.to_string_lossy().to_string().as_str())
    );
    assert_ne!(
        child.status,
        SessionStatus::Idle,
        "the fork workflow must have started"
    );

    // The caller conversation was copied without the dangling tool call, and
    // the task is the last user message.
    let messages = messages_of(&child_id).await;
    assert_eq!(
        messages.len(),
        2,
        "expected the copied user message + the task"
    );
    assert_eq!(messages[0].role, "user");
    assert_eq!(message_text(&messages[0]), "earlier task");
    assert_eq!(messages[1].role, "user");
    assert_eq!(message_text(&messages[1]), "continue the work");
    assert_eq!(messages[1].source, Some(MessageSource::AgentTool));

    std::fs::remove_dir_all(&harness.workspace).ok();
}

/// #3637: `configId` and `complexity` act as overrides on the fork path; the
/// child still forks the caller.
#[tokio::test]
async fn fork_applies_config_and_complexity_overrides() {
    let _lock = crate::state::lock_test_global_state().await;
    let harness = harness().await;

    crate::state::get_assistant_repository()
        .create_assistant(
            "fork-alt-assistant-3637".to_string(),
            "Alt assistant".to_string(),
            serde_json::json!({ "systemPrompt": "alt" }).to_string(),
        )
        .await
        .expect("alt assistant row");
    crate::state::get_settings_repository()
        .set(
            "complexityModelMapping",
            json!({ "high": { "model": "m-high", "provider": "p-high" } }),
        )
        .await
        .expect("complexity mapping setting");

    let result = spawn_session(
        &harness.server,
        json!({
            "fork": true,
            "configId": "fork-alt-assistant-3637",
            "complexity": "high",
            "task": "escalated fork task",
        }),
        CALLER,
    )
    .await
    .expect("a fork spawn must not be an internal error");
    assert_ne!(result.is_error, Some(true), "{}", result_text(&result));

    let data = structured(&result);
    assert_eq!(
        data["assistantId"].as_str(),
        Some("fork-alt-assistant-3637")
    );
    assert_eq!(data["model"].as_str(), Some("m-high"));
    assert_eq!(data["provider"].as_str(), Some("p-high"));

    let child_id = child_id_of(&result);
    let child = harness
        .manager
        .get_session(&child_id)
        .await
        .expect("get child")
        .expect("child row");
    assert_eq!(
        child.assistant_id.as_deref(),
        Some("fork-alt-assistant-3637")
    );
    assert_eq!(child.model, "m-high");
    assert_eq!(child.provider, "p-high");
    assert_eq!(child.parent_session_id.as_deref(), Some(CALLER));
    assert_eq!(child.forked_from.as_deref(), Some(CALLER));

    // The task still starts the forked workflow.
    let messages = messages_of(&child_id).await;
    assert_eq!(
        message_text(messages.last().expect("messages")),
        "escalated fork task"
    );

    std::fs::remove_dir_all(&harness.workspace).ok();
}

/// #3637: a fork always shares the caller workspace, so `workspaceOverride`
/// is an input error and no child is created.
#[tokio::test]
async fn fork_rejects_workspace_override_and_creates_no_child() {
    let _lock = crate::state::lock_test_global_state().await;
    let harness = harness().await;

    let result = spawn_session(
        &harness.server,
        json!({ "fork": true, "workspaceOverride": "current", "task": "t" }),
        CALLER,
    )
    .await
    .expect("a rejected argument must not be an internal error");
    assert_eq!(result.is_error, Some(true));
    let text = result_text(&result);
    assert!(text.contains("workspaceOverride"), "{text}");

    let children = crate::state::get_session_repository()
        .get_child_sessions(CALLER)
        .await
        .expect("child sessions");
    assert!(children.is_empty(), "no child may be created: {children:?}");

    std::fs::remove_dir_all(&harness.workspace).ok();
}

/// #3637: an unknown `configId` override gets the same guided error as the
/// normal spawn path, and no child is created.
#[tokio::test]
async fn fork_with_unknown_config_id_returns_guided_error_and_creates_no_child() {
    let _lock = crate::state::lock_test_global_state().await;
    let harness = harness().await;

    let result = spawn_session(
        &harness.server,
        json!({ "fork": true, "configId": "no-such-assistant", "task": "t" }),
        CALLER,
    )
    .await
    .expect("a bad configId must not be an internal error");
    assert_eq!(result.is_error, Some(true));
    let text = result_text(&result);
    assert!(
        text.contains("Agent configuration 'no-such-assistant' not found"),
        "{text}"
    );

    let children = crate::state::get_session_repository()
        .get_child_sessions(CALLER)
        .await
        .expect("child sessions");
    assert!(children.is_empty(), "no child may be created: {children:?}");

    std::fs::remove_dir_all(&harness.workspace).ok();
}

/// #3637: `fork: false` and absent `fork` keep the previous contract —
/// `configId`, `complexity`, and `task` stay required, and a non-boolean
/// `fork` is an input error. These checks need no session manager.
#[tokio::test]
async fn fork_false_and_absent_keep_the_required_argument_contract() {
    let db = Database::connect("sqlite::memory:")
        .await
        .expect("memory db");
    let server = AgentServer::new(CALLER.to_string(), Arc::new(db), None)
        .await
        .expect("server");

    let full = json!({ "configId": "cfg", "task": "do it", "complexity": "low" });
    for (args, param) in [
        (without(&full, "configId"), "configId"),
        (without(&full, "task"), "task"),
        (without(&full, "complexity"), "complexity"),
    ] {
        for fork in [json!(false), Value::Null] {
            let mut args = args.clone();
            if !fork.is_null() {
                args.as_object_mut()
                    .expect("object")
                    .insert("fork".to_string(), fork);
            }
            let result = spawn_session(&server, args, CALLER)
                .await
                .expect("a missing argument must not be an internal error");
            assert_eq!(result.is_error, Some(true));
            let text = result_text(&result);
            assert!(text.contains(&format!("'{param}'")), "{text}");
        }
    }

    let result = spawn_session(&server, json!({ "fork": "yes", "task": "t" }), CALLER)
        .await
        .expect("a bad fork value must not be an internal error");
    assert_eq!(result.is_error, Some(true));
    assert!(result_text(&result).contains("fork must be a JSON boolean"));
}

fn without(args: &Value, key: &str) -> Value {
    let mut args = args.clone();
    if let Some(map) = args.as_object_mut() {
        map.remove(key);
    }
    args
}
