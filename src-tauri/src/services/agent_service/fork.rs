//! #3636: backend session fork.
//!
//! [`AgentService::fork_session`] creates a new session row from an existing
//! session: a copy of the source conversation up to an optional message, the
//! source's compact context (when its `to_id` is inside the copied set), the
//! source's attachment stores with fresh content ids, and planning rows (only
//! for a fork at the last message). The new session **shares** the source
//! workspace directory — no workspace files are copied. Docker forks share
//! the host path but get their own container name.

use std::collections::HashMap;

use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde_json::{json, Value};

use crate::entity::{chunk, content, planning_goal, planning_scratchpad, planning_todo, store};
use crate::models::chat::Message;
use crate::repositories::compact_context_repository::CompactContextRepository as _;
use crate::repositories::message_repository::MessageRepository as _;
use crate::repositories::session_repository::{SessionRepository as _, SessionStatus};
use crate::utils::session_id::generate_session_id;

use super::AgentService;

/// Inputs of [`AgentService::fork_session`].
#[derive(Debug, Clone)]
pub struct ForkSessionParams {
    /// Session to fork from (must exist).
    pub source_session_id: String,
    /// Copy source messages up to and including this message id. When absent,
    /// all messages are copied.
    pub up_to_message_id: Option<String>,
    /// Optional `parent_session_id` for the new session row.
    pub parent_session_id: Option<String>,
    /// Optional name for the new session; falls back to the source name.
    pub name: Option<String>,
}

impl AgentService {
    /// Fork `params.source_session_id` into a new session sharing its
    /// workspace directory. Returns the new session id.
    pub async fn fork_session(params: ForkSessionParams) -> Result<String, String> {
        let db = crate::state::get_database_connection().clone();
        let session_repo = crate::state::get_session_repository();
        let msg_repo = crate::state::get_message_repository();
        let compact_repo = crate::state::get_compact_context_repository();

        let source = session_repo
            .get_session(&params.source_session_id)
            .await
            .map_err(|e| format!("Failed to load source session: {e}"))?
            .ok_or_else(|| format!("Source session not found: {}", params.source_session_id))?;

        let new_id = generate_session_id();
        let now = chrono::Utc::now().timestamp_millis();

        // 1. Load source messages oldest-first (rowid order).
        let mut messages: Vec<Message> = Vec::new();
        let mut after: Option<i64> = None;
        loop {
            let page = msg_repo
                .get_messages_after_rowid(&source.id, after, 500)
                .await
                .map_err(|e| format!("Failed to read source messages: {e}"))?;
            messages.extend(page.items);
            if !page.has_more {
                break;
            }
            after = page.last_row_id;
        }
        let last_message_id = messages.last().map(|m| m.id.clone());

        if let Some(up_to) = &params.up_to_message_id {
            let position = messages
                .iter()
                .position(|m| &m.id == up_to)
                .ok_or_else(|| {
                    format!(
                        "up_to_message_id {up_to} is not a message of session {}",
                        source.id
                    )
                })?;
            messages.truncate(position + 1);
        }
        let includes_last_message = match &params.up_to_message_id {
            None => true,
            Some(up_to) => last_message_id.as_deref() == Some(up_to.as_str()),
        };

        // A busy source ends on an assistant tool call without a result;
        // drop the dangling tail so the fork's tool chains stay complete.
        let mut messages =
            crate::agent::llm::context_selector::remove_incomplete_tool_chains(messages);

        // 2. Create the new session row first: `messages.session_id` has a
        // foreign key onto `sessions.id`, so the row must exist before the
        // copied messages are inserted.
        let shared_workspace = source.workspace_override.clone().unwrap_or_else(|| {
            crate::session::get_session_manager()
                .map(|manager| {
                    manager
                        .directory_service
                        .get_workspace_dir(&source.id)
                        .to_string_lossy()
                        .to_string()
                })
                .unwrap_or_default()
        });
        if shared_workspace.is_empty() {
            return Err("Source session has no resolvable workspace directory".to_string());
        }

        let mut fork = source.clone();
        fork.id = new_id.clone();
        fork.name = params.name.clone().or_else(|| source.name.clone());
        fork.status = SessionStatus::Idle;
        // The reason describes why the SOURCE has its status; an Idle fork
        // inherits neither the status nor its explanation.
        fork.status_reason = None;
        fork.parent_session_id = params.parent_session_id.clone();
        fork.forked_from = Some(source.id.clone());
        // Lineage row (#3655 G1.1 / G2.1): a fork with a parent is a child one
        // level below the source and shares the source's lineage, mirroring
        // `resolve_fork_lineage`; an independent fork (parent None, e.g. the
        // UI fork from #3638) is a new root session like any other root.
        if params.parent_session_id.is_some() {
            fork.depth = Some(source.depth.unwrap_or(0).saturating_add(1));
            fork.lineage_id = Some(
                source
                    .lineage_id
                    .clone()
                    .unwrap_or_else(|| source.id.clone()),
            );
        } else {
            fork.depth = Some(0);
            fork.lineage_id = Some(new_id.clone());
        }
        fork.is_bookmarked = false;
        fork.created_at = now;
        fork.updated_at = now;
        fork.last_viewed_at = None;
        fork.last_message_at = None;
        fork.last_attention_at = None;
        fork.last_attention_reason = None;
        fork.workspace_override = Some(shared_workspace.clone());
        if fork.workspace_isolation
            == crate::models::workspace_isolation::WorkspaceIsolationMode::Docker
        {
            // Shared host path, own container; the source container is not
            // committed and is replaced by a new one on first use.
            fork.docker_host_workspace_path = Some(shared_workspace.clone());
            fork.docker_container_name = Some(format!("libragent-session-{new_id}"));
        } else {
            fork.docker_host_workspace_path = None;
            fork.docker_container_name = None;
        }

        session_repo
            .upsert_session(&fork)
            .await
            .map_err(|e| format!("Failed to create the fork session row: {e}"))?;

        session_repo
            .update_session_tool_override(&new_id, source.tool_config_override.as_ref())
            .await
            .map_err(|e| format!("Failed to copy the tool config override: {e}"))?;

        // 3. Attachment stores/contents/chunks get fresh ids in the new
        // session; map old -> new content ids for `messages.attachments`.
        let content_id_map = copy_attachments(&db, &source.id, &new_id, now).await?;

        // 4. Re-id the copied messages and repoint their attachments.
        let mut message_id_map: HashMap<String, String> = HashMap::new();
        for message in &mut messages {
            let fresh = cuid2::create_id();
            message_id_map.insert(message.id.clone(), fresh.clone());
            message.id = fresh;
            message.session_id = new_id.clone();
            if let Some(Value::Array(items)) = &mut message.attachments {
                for item in items.iter_mut() {
                    let Some(object) = item.as_object_mut() else {
                        continue;
                    };
                    object.insert("sessionId".to_string(), json!(new_id));
                    if let Some(old_content_id) = object.get("contentId").and_then(Value::as_str) {
                        if let Some(fresh_content_id) = content_id_map.get(old_content_id) {
                            object.insert("contentId".to_string(), json!(fresh_content_id));
                        }
                    }
                }
            }
        }
        if !messages.is_empty() {
            msg_repo
                .insert_many(messages)
                .await
                .map_err(|e| format!("Failed to insert copied messages: {e}"))?;
        }

        // 5. Compact context only when its anchor message was copied.
        if let Some(record) = compact_repo
            .get_by_session_id(&source.id)
            .await
            .map_err(|e| format!("Failed to read source compact context: {e}"))?
        {
            if let Some(fresh_anchor) = message_id_map.get(&record.to_id) {
                compact_repo
                    .upsert(
                        &crate::repositories::compact_context_repository::CompactContextRecord {
                            id: format!("cc_{}", cuid2::create_id()),
                            session_id: new_id.clone(),
                            to_id: fresh_anchor.clone(),
                            condensed_count: record.condensed_count,
                            summary: record.summary,
                            created_at: record.created_at,
                        },
                    )
                    .await
                    .map_err(|e| format!("Failed to copy compact context: {e}"))?;
            }
        }

        // 6. Planning rows only make sense for a fork at the last message.
        if includes_last_message {
            copy_planning_rows(&db, &source.id, &new_id).await?;
        }

        // 7. Register the shared workspace in the pool so tools and the
        // WorkspaceService see the shared directory immediately.
        if let Ok(manager) = crate::session::get_session_manager() {
            if let Err(error) = manager
                .register_session_override(&new_id, std::path::PathBuf::from(&shared_workspace))
                .await
            {
                log::warn!(
                    "Failed to register the shared workspace of fork session '{new_id}': {error}"
                );
            }
        }

        Ok(new_id)
    }
}

/// Copy the source session's attachment `stores`, `contents` and `chunks`
/// rows into `destination_session_id` with fresh content ids. Returns the
/// old -> new content id map.
async fn copy_attachments(
    db: &DatabaseConnection,
    source_session_id: &str,
    destination_session_id: &str,
    now_millis: i64,
) -> Result<HashMap<String, String>, String> {
    let mut content_id_map: HashMap<String, String> = HashMap::new();
    let now = chrono::DateTime::from_timestamp_millis(now_millis)
        .map(|value| value.to_rfc3339())
        .unwrap_or_default();

    if let Some(source_store) = store::Entity::find_by_id(source_session_id)
        .one(db)
        .await
        .map_err(|e| format!("Failed to read source attachment store: {e}"))?
    {
        store::Entity::insert(store::ActiveModel {
            session_id: Set(destination_session_id.to_string()),
            name: Set(source_store.name),
            description: Set(source_store.description),
            created_at: Set(now.clone()),
            updated_at: Set(now.clone()),
        })
        .exec(db)
        .await
        .map_err(|e| format!("Failed to copy attachment store: {e}"))?;
    }

    let contents = content::Entity::find()
        .filter(content::Column::SessionId.eq(source_session_id))
        .all(db)
        .await
        .map_err(|e| format!("Failed to read source attachment contents: {e}"))?;

    for source_content in contents {
        let fresh_content_id = format!("content_{}", cuid2::create_id());
        content_id_map.insert(source_content.id.clone(), fresh_content_id.clone());

        content::Entity::insert(content::ActiveModel {
            id: Set(fresh_content_id.clone()),
            session_id: Set(destination_session_id.to_string()),
            filename: Set(source_content.filename),
            mime_type: Set(source_content.mime_type),
            size: Set(source_content.size),
            line_count: Set(source_content.line_count),
            preview: Set(source_content.preview),
            uploaded_at: Set(source_content.uploaded_at),
            chunk_count: Set(source_content.chunk_count),
            last_accessed_at: Set(source_content.last_accessed_at),
            content: Set(source_content.content),
            src_url: Set(source_content.src_url),
        })
        .exec(db)
        .await
        .map_err(|e| format!("Failed to copy attachment content: {e}"))?;

        let chunks = chunk::Entity::find()
            .filter(chunk::Column::ContentId.eq(source_content.id))
            .all(db)
            .await
            .map_err(|e| format!("Failed to read source attachment chunks: {e}"))?;
        let chunk_models: Vec<chunk::ActiveModel> = chunks
            .into_iter()
            .map(|source_chunk| chunk::ActiveModel {
                id: Set(format!("chunk_{}", cuid2::create_id())),
                content_id: Set(fresh_content_id.clone()),
                chunk_index: Set(source_chunk.chunk_index),
                text: Set(source_chunk.text),
                start_line: Set(source_chunk.start_line),
                end_line: Set(source_chunk.end_line),
            })
            .collect();
        if !chunk_models.is_empty() {
            chunk::Entity::insert_many(chunk_models)
                .exec(db)
                .await
                .map_err(|e| format!("Failed to copy attachment chunks: {e}"))?;
        }
    }

    Ok(content_id_map)
}

/// Copy `planning_goals`, `planning_todos` and `planning_scratchpad` rows of
/// the source session into the fork with fresh ids.
async fn copy_planning_rows(
    db: &DatabaseConnection,
    source_session_id: &str,
    destination_session_id: &str,
) -> Result<(), String> {
    let goals = planning_goal::Entity::find()
        .filter(planning_goal::Column::SessionId.eq(source_session_id))
        .all(db)
        .await
        .map_err(|e| format!("Failed to read source planning goals: {e}"))?;
    // `id` stays unset: SQLite INTEGER PRIMARY KEY assigns a fresh rowid,
    // matching the insert pattern in planning_repository.
    let goal_models: Vec<planning_goal::ActiveModel> = goals
        .into_iter()
        .map(|goal| planning_goal::ActiveModel {
            session_id: Set(destination_session_id.to_string()),
            goal_text: Set(goal.goal_text),
            status: Set(goal.status),
            created_at: Set(goal.created_at),
            ..Default::default()
        })
        .collect();
    if !goal_models.is_empty() {
        planning_goal::Entity::insert_many(goal_models)
            .exec(db)
            .await
            .map_err(|e| format!("Failed to copy planning goals: {e}"))?;
    }

    let todos = planning_todo::Entity::find()
        .filter(planning_todo::Column::SessionId.eq(source_session_id))
        .all(db)
        .await
        .map_err(|e| format!("Failed to read source planning todos: {e}"))?;
    let todo_models: Vec<planning_todo::ActiveModel> = todos
        .into_iter()
        .map(|todo| planning_todo::ActiveModel {
            session_id: Set(destination_session_id.to_string()),
            content: Set(todo.content),
            description: Set(todo.description),
            priority: Set(todo.priority),
            is_checked: Set(todo.is_checked),
            status: Set(todo.status),
            created_at: Set(todo.created_at),
            updated_at: Set(todo.updated_at),
            ..Default::default()
        })
        .collect();
    if !todo_models.is_empty() {
        planning_todo::Entity::insert_many(todo_models)
            .exec(db)
            .await
            .map_err(|e| format!("Failed to copy planning todos: {e}"))?;
    }

    let scratchpads = planning_scratchpad::Entity::find()
        .filter(planning_scratchpad::Column::SessionId.eq(source_session_id))
        .all(db)
        .await
        .map_err(|e| format!("Failed to read source planning scratchpad: {e}"))?;
    let scratchpad_models: Vec<planning_scratchpad::ActiveModel> = scratchpads
        .into_iter()
        .map(|scratchpad| planning_scratchpad::ActiveModel {
            session_id: Set(destination_session_id.to_string()),
            content: Set(scratchpad.content),
            title: Set(scratchpad.title),
            source: Set(scratchpad.source),
            tags: Set(scratchpad.tags),
            created_at: Set(scratchpad.created_at),
            updated_at: Set(scratchpad.updated_at),
            ..Default::default()
        })
        .collect();
    if !scratchpad_models.is_empty() {
        planning_scratchpad::Entity::insert_many(scratchpad_models)
            .exec(db)
            .await
            .map_err(|e| format!("Failed to copy planning scratchpad: {e}"))?;
    }

    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
    use crate::agent::types::{ToolCall, ToolCallFunction};
    use crate::mcp::types::MCPContent;
    use crate::repositories::{
        MessageRepository, PlanningRepository, SessionMetadata, SessionRepository,
        SqliteMessageRepository, SqliteSessionRepository,
    };
    use std::path::PathBuf;
    use std::sync::Arc;

    /// In-memory database with the state repositories `fork_session` reads.
    /// The returned Arc keeps the in-memory connection alive.
    async fn setup_state() -> Arc<sea_orm::DatabaseConnection> {
        let env = init_isolated_test_env().await;
        let db = env.db;
        let connection = db.as_ref().clone();
        crate::state::set_database_connection(connection.clone());
        crate::state::set_session_repository(SqliteSessionRepository::new(connection.clone()));
        crate::state::set_message_repository(SqliteMessageRepository::new(connection.clone()));
        db
    }

    fn message(id: &str, session_id: &str, role: &str) -> Message {
        Message {
            id: id.to_string(),
            session_id: session_id.to_string(),
            role: role.to_string(),
            content: vec![MCPContent::Text {
                text: format!("{role} {id}"),
            }],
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
            created_at: 0,
            updated_at: 0,
            source: None,
            error: None,
            metadata: None,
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

    fn temp_workspace(tag: &str) -> PathBuf {
        let workspace =
            std::env::temp_dir().join(format!("libragent-fork-{tag}-{}", cuid2::create_id()));
        std::fs::create_dir_all(&workspace).expect("temp workspace");
        workspace
    }

    async fn insert_content(db: &sea_orm::DatabaseConnection, id: &str, session_id: &str) {
        content::Entity::insert(content::ActiveModel {
            id: Set(id.to_string()),
            session_id: Set(session_id.to_string()),
            filename: Set("note.txt".to_string()),
            mime_type: Set("text/plain".to_string()),
            size: Set(4),
            line_count: Set(1),
            preview: Set("note".to_string()),
            uploaded_at: Set("2026-01-01T00:00:00Z".to_string()),
            chunk_count: Set(0),
            last_accessed_at: Set("2026-01-01T00:00:00Z".to_string()),
            content: Set("note".to_string()),
            src_url: Set(None),
        })
        .exec(db)
        .await
        .expect("content row");
    }

    /// #3636: a fork copies the conversation up to the selected message with
    /// fresh ids, the source row fields, and the shared workspace; the source
    /// keeps its own messages and attachment contents.
    #[tokio::test]
    async fn fork_session_copies_messages_up_to_the_selected_one() {
        let db = setup_state().await;
        let session_repo = crate::state::get_session_repository();
        let msg_repo = crate::state::get_message_repository();

        let workspace = temp_workspace("upto");
        let mut source = SessionMetadata::test_fixture("src-fork");
        source.workspace_override = Some(workspace.to_string_lossy().to_string());
        session_repo
            .upsert_session(&source)
            .await
            .expect("source row");

        msg_repo
            .insert_many(vec![
                message("m1", "src-fork", "user"),
                message("m2", "src-fork", "assistant"),
                message("m3", "src-fork", "user"),
            ])
            .await
            .expect("source messages");

        // `contents.session_id` has a foreign key onto `stores.session_id`.
        store::Entity::insert(store::ActiveModel {
            session_id: Set("src-fork".to_string()),
            name: Set(None),
            description: Set(None),
            created_at: Set("2026-01-01T00:00:00Z".to_string()),
            updated_at: Set("2026-01-01T00:00:00Z".to_string()),
        })
        .exec(db.as_ref())
        .await
        .expect("store row");
        insert_content(&db, "content_old", "src-fork").await;
        let mut m2 = msg_repo.get_by_id("m2").await.unwrap().expect("m2");
        m2.attachments = Some(serde_json::json!([
            { "sessionId": "src-fork", "contentId": "content_old" }
        ]));
        msg_repo.insert_many(vec![m2]).await.expect("m2 update");

        // The compact context anchors on m3, which the fork does not copy.
        crate::state::get_compact_context_repository()
            .upsert(
                &crate::repositories::compact_context_repository::CompactContextRecord {
                    id: "cc-src".to_string(),
                    session_id: "src-fork".to_string(),
                    to_id: "m3".to_string(),
                    condensed_count: Some(1),
                    summary: "summary".to_string(),
                    created_at: 1,
                },
            )
            .await
            .expect("compact row");

        let new_id = AgentService::fork_session(ForkSessionParams {
            source_session_id: "src-fork".to_string(),
            up_to_message_id: Some("m2".to_string()),
            parent_session_id: None,
            name: Some("Fork".to_string()),
        })
        .await
        .expect("fork_session");

        // New session row: forked_from, idle, the shared workspace, the name.
        let fork = session_repo
            .get_session(&new_id)
            .await
            .expect("get fork")
            .expect("fork row");
        assert_eq!(fork.forked_from.as_deref(), Some("src-fork"));
        assert_eq!(fork.status, SessionStatus::Idle);
        assert_eq!(fork.name.as_deref(), Some("Fork"));
        assert_eq!(
            fork.workspace_override.as_deref(),
            Some(workspace.to_string_lossy().to_string().as_str())
        );

        // Messages: m1 and m2 copied with new ids; m3 not copied.
        let copied = messages_of(&new_id).await;
        assert_eq!(copied.len(), 2);
        assert!(!copied.iter().any(|m| m.id == "m1" || m.id == "m3"));
        let source_messages = messages_of("src-fork").await;
        assert_eq!(source_messages.len(), 3);

        // The copied attachment points at the new session and a new content id.
        let attachment_item = copied
            .iter()
            .find_map(|m| m.attachments.as_ref())
            .and_then(|value| value.get(0).cloned())
            .expect("copied attachment item");
        assert_eq!(attachment_item["sessionId"], serde_json::json!(new_id));
        let new_content_id = attachment_item["contentId"]
            .as_str()
            .expect("new content id");
        assert_ne!(new_content_id, "content_old");
        assert!(content::Entity::find_by_id(new_content_id)
            .one(db.as_ref())
            .await
            .expect("copied content")
            .is_some());
        assert!(content::Entity::find_by_id("content_old")
            .one(db.as_ref())
            .await
            .expect("source content")
            .is_some());

        // The compact context anchors on m3, which was not copied.
        assert!(crate::state::get_compact_context_repository()
            .get_by_session_id(&new_id)
            .await
            .expect("compact lookup")
            .is_none());

        std::fs::remove_dir_all(&workspace).ok();
    }

    /// #3636: a fork at the last message copies the planning rows and the
    /// compact context, remapping the compact anchor to the copied message.
    #[tokio::test]
    async fn fork_session_at_last_message_copies_planning_and_compact_context() {
        let db = setup_state().await;
        let _ = db;
        let session_repo = crate::state::get_session_repository();
        let msg_repo = crate::state::get_message_repository();
        let planning_repo = crate::state::get_planning_repository();
        let compact_repo = crate::state::get_compact_context_repository();

        let workspace = temp_workspace("last");
        let mut source = SessionMetadata::test_fixture("src-fork-last");
        source.workspace_override = Some(workspace.to_string_lossy().to_string());
        session_repo
            .upsert_session(&source)
            .await
            .expect("source row");

        // `sessions.parent_session_id` has a foreign key onto `sessions.id`.
        let parent = SessionMetadata::test_fixture("parent-x");
        session_repo
            .upsert_session(&parent)
            .await
            .expect("parent row");

        let mut assistant = message("a1", "src-fork-last", "assistant");
        assistant.tool_calls = Some(vec![ToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "workspace__runShell".to_string(),
                arguments: "{}".to_string(),
            },
        }]);
        let mut tool_result = message("t1", "src-fork-last", "tool");
        tool_result.tool_call_id = Some("call-1".to_string());
        msg_repo
            .insert_many(vec![
                message("u1", "src-fork-last", "user"),
                assistant,
                tool_result,
            ])
            .await
            .expect("source messages");

        planning_repo
            .create_goal("src-fork-last", "ship the fork")
            .await
            .expect("goal");
        compact_repo
            .upsert(
                &crate::repositories::compact_context_repository::CompactContextRecord {
                    id: "cc-src".to_string(),
                    session_id: "src-fork-last".to_string(),
                    to_id: "a1".to_string(),
                    condensed_count: Some(1),
                    summary: "summary".to_string(),
                    created_at: 1,
                },
            )
            .await
            .expect("compact row");

        let new_id = AgentService::fork_session(ForkSessionParams {
            source_session_id: "src-fork-last".to_string(),
            up_to_message_id: None,
            parent_session_id: Some("parent-x".to_string()),
            name: None,
        })
        .await
        .expect("fork_session");

        let fork = session_repo
            .get_session(&new_id)
            .await
            .expect("get fork")
            .expect("fork row");
        assert_eq!(fork.parent_session_id.as_deref(), Some("parent-x"));
        assert_eq!(fork.name, source.name);

        // The complete tool chain is copied with new ids.
        let copied = messages_of(&new_id).await;
        assert_eq!(copied.len(), 3);
        let copied_a1_id = copied[1].id.clone();
        assert_eq!(copied[1].role, "assistant");

        // Planning rows are copied for a fork at the last message.
        let goal = planning_repo
            .get_active_goal(&new_id)
            .await
            .expect("goal lookup")
            .expect("copied goal");
        assert_eq!(goal.goal_text, "ship the fork");

        // The compact context is copied and its anchor points at the copy.
        let compact = compact_repo
            .get_by_session_id(&new_id)
            .await
            .expect("compact lookup")
            .expect("copied compact context");
        assert_eq!(compact.to_id, copied_a1_id);
        assert_eq!(compact.session_id, new_id);

        std::fs::remove_dir_all(&workspace).ok();
    }

    /// #3636: a trailing assistant tool call without a result (a busy source)
    /// is not copied into the fork.
    #[tokio::test]
    async fn fork_session_drops_a_dangling_tool_call() {
        setup_state().await;
        let session_repo = crate::state::get_session_repository();
        let msg_repo = crate::state::get_message_repository();

        let workspace = temp_workspace("dangling");
        let mut source = SessionMetadata::test_fixture("src-dangling");
        source.workspace_override = Some(workspace.to_string_lossy().to_string());
        session_repo
            .upsert_session(&source)
            .await
            .expect("source row");

        let mut assistant = message("a1", "src-dangling", "assistant");
        // A busy assistant turn carries only the unresolved tool call.
        assistant.content = vec![];
        assistant.tool_calls = Some(vec![ToolCall {
            id: "call-1".to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "workspace__runShell".to_string(),
                arguments: "{}".to_string(),
            },
        }]);
        msg_repo
            .insert_many(vec![message("u1", "src-dangling", "user"), assistant])
            .await
            .expect("source messages");

        let new_id = AgentService::fork_session(ForkSessionParams {
            source_session_id: "src-dangling".to_string(),
            up_to_message_id: None,
            parent_session_id: None,
            name: None,
        })
        .await
        .expect("fork_session");

        let copied = messages_of(&new_id).await;
        assert_eq!(copied.len(), 1);
        assert_eq!(copied[0].role, "user");

        std::fs::remove_dir_all(&workspace).ok();
    }

    /// #3655 G1.1: the fork row persists the depth one level below the source
    /// and shares the source's lineage id, matching `resolve_fork_lineage`.
    #[tokio::test]
    async fn fork_session_persists_incremented_depth_and_source_lineage() {
        let _db = setup_state().await;
        let session_repo = crate::state::get_session_repository();

        let workspace = temp_workspace("depth");
        let mut source = SessionMetadata::test_fixture("src-depth");
        source.workspace_override = Some(workspace.to_string_lossy().to_string());
        source.depth = Some(0);
        session_repo
            .upsert_session(&source)
            .await
            .expect("source row");

        let new_id = AgentService::fork_session(ForkSessionParams {
            source_session_id: "src-depth".to_string(),
            up_to_message_id: None,
            parent_session_id: Some("src-depth".to_string()),
            name: None,
        })
        .await
        .expect("fork_session");

        let fork = session_repo
            .get_session(&new_id)
            .await
            .expect("db")
            .expect("fork row");
        assert_eq!(fork.depth, Some(1));
        assert_eq!(fork.lineage_id, Some("src-depth".to_string()));
        assert_eq!(fork.parent_session_id, Some("src-depth".to_string()));

        std::fs::remove_dir_all(&workspace).ok();
    }

    /// #3655 G2.1: an independent fork (parent None) is a new root session:
    /// depth 0 and its own lineage id, not the source's child lineage.
    #[tokio::test]
    async fn fork_session_without_parent_is_a_root_lineage_row() {
        let _db = setup_state().await;
        let session_repo = crate::state::get_session_repository();

        let workspace = temp_workspace("root-fork");
        let mut source = SessionMetadata::test_fixture("src-root");
        source.workspace_override = Some(workspace.to_string_lossy().to_string());
        source.depth = Some(0);
        session_repo
            .upsert_session(&source)
            .await
            .expect("source row");

        let new_id = AgentService::fork_session(ForkSessionParams {
            source_session_id: "src-root".to_string(),
            up_to_message_id: None,
            parent_session_id: None,
            name: None,
        })
        .await
        .expect("fork_session");

        let fork = session_repo
            .get_session(&new_id)
            .await
            .expect("db")
            .expect("fork row");
        assert_eq!(fork.depth, Some(0));
        assert_eq!(fork.lineage_id, Some(new_id.clone()));
        assert_eq!(fork.forked_from, Some("src-root".to_string()));

        std::fs::remove_dir_all(&workspace).ok();
    }
}
