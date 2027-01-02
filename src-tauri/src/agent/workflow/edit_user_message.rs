use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::{AgentSession, MAX_CACHED_MESSAGES};
use crate::models::chat::Message;
use crate::repositories::compact_context_repository::CompactContextRepository as _;
use crate::repositories::message_repository::MessageRepository as _;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Result of editing a user message (#3753): the edited message id and the
/// ids removed from that point onward (the edited message included).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditUserMessagePlan {
    pub edited_message_id: String,
    pub deleted_message_ids: Vec<String>,
}

/// Find `message_id` in the transcript (oldest first) and collect it and all
/// following rows as the deletion set.
///
/// `message_id` must name an external user message of the session; assistant,
/// tool, and internal synthetic user messages are rejected.
pub fn plan_edit_user_message(
    messages: &[Message],
    message_id: &str,
) -> Result<EditUserMessagePlan, String> {
    let index = messages
        .iter()
        .position(|message| message.id == message_id)
        .ok_or_else(|| {
            format!("Cannot edit: message {message_id} is not part of the session transcript")
        })?;

    let target = &messages[index];
    if target.role != "user" || target.is_internal_synthetic_user_message() {
        return Err(format!(
            "Cannot edit: message {message_id} is not an external user message"
        ));
    }

    Ok(EditUserMessagePlan {
        edited_message_id: message_id.to_string(),
        deleted_message_ids: messages[index..]
            .iter()
            .map(|message| message.id.clone())
            .collect(),
    })
}

/// Edit a user message (#3753): remove the edited message and every later
/// message from the session (idle only) so the caller can re-add the edited
/// message and re-run the agent from that point.
///
/// The removal half follows [`crate::agent::workflow::regenerate_last_turn`]:
/// the same idle/compaction/approval guards, cache + database removal, and
/// `MessagesRemoved` event. The re-run half is deliberately not done here:
/// after the removal the transcript usually ends with the previous completed
/// assistant turn, where `resume_workflow` does nothing, so the caller
/// (`AgentSessionManager::edit_user_message`) re-adds the message through
/// `inject_messages`, which starts a fresh workflow from an idle session.
pub async fn edit_user_message(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &Arc<dyn AgentEventDispatcher>,
    session_id: String,
    message_id: String,
) -> Result<EditUserMessagePlan, String> {
    {
        let active = active_sessions.read().await;
        let session = active
            .get(&session_id)
            .ok_or_else(|| format!("Session {session_id} not found in active sessions"))?;

        if session.metadata.status != SessionStatus::Idle {
            return Err(format!(
                "Cannot edit message for session {session_id}: status is {:?} (must be Idle)",
                session.metadata.status
            ));
        }

        if session.compaction.snapshot().await.is_in_flight() {
            return Err(format!(
                "Cannot edit message for session {session_id} while compaction is in flight"
            ));
        }

        if !session.pending_approvals.read().await.is_empty() {
            return Err(format!(
                "Cannot edit message for session {session_id}: pending tool approvals remain"
            ));
        }
    }

    crate::agent::lifecycle::ensure_cache_initialized(active_sessions, &session_id).await?;

    // Read the full transcript from the database in rowid order: the
    // in-memory cache holds only the most recent MAX_CACHED_MESSAGES
    // messages, and the edited message may be older than that window (#3753).
    let message_repo = crate::state::get_message_repository();
    let mut transcript: Vec<Message> = Vec::new();
    let mut after_row_id: Option<i64> = None;
    loop {
        let page = message_repo
            .get_messages_after_rowid(&session_id, after_row_id, 500)
            .await
            .map_err(|e| format!("Failed to read messages for session {session_id}: {e}"))?;
        transcript.extend(page.items);
        if !page.has_more {
            break;
        }
        after_row_id = page.last_row_id;
    }

    let plan = plan_edit_user_message(&transcript, &message_id)?;

    // A compact context whose anchor is inside the deletion set summarizes
    // messages that no longer exist; drop it together with the deletion.
    let compact_anchor_deleted = {
        let active = active_sessions.read().await;
        let session = active
            .get(&session_id)
            .ok_or_else(|| format!("Session {session_id} not found in active sessions"))?;
        let compact = session.compact_context.read().await;
        compact.as_ref().is_some_and(|record| {
            plan.deleted_message_ids
                .iter()
                .any(|id| id == &record.to_id)
        })
    };

    // Re-check Idle under write lock before mutating history (status race).
    {
        let mut active = active_sessions.write().await;
        let session = active
            .get_mut(&session_id)
            .ok_or_else(|| format!("Session {session_id} not found in active sessions"))?;

        if session.metadata.status != SessionStatus::Idle {
            return Err(format!(
                "Cannot edit message for session {session_id}: status changed to {:?}",
                session.metadata.status
            ));
        }

        let mut messages = session.messages.write().await;
        let delete_set: std::collections::HashSet<&str> = plan
            .deleted_message_ids
            .iter()
            .map(String::as_str)
            .collect();
        // Rebuild the cache from the database transcript (the source of
        // truth) instead of only `retain`-ing it: when the edited message is
        // older than the cache window, `retain` drops every cached message
        // and the rerun would lose the surviving earlier context (#3754
        // G1.2). Keep the trailing MAX_CACHED_MESSAGES of the surviving
        // prefix — the same slice `ensure_cache_initialized` would load.
        let surviving: Vec<Message> = transcript
            .iter()
            .filter(|message| !delete_set.contains(message.id.as_str()))
            .cloned()
            .collect();
        let cache_start = surviving.len().saturating_sub(MAX_CACHED_MESSAGES);
        *messages = surviving[cache_start..].to_vec();
    }

    for deleted_id in &plan.deleted_message_ids {
        message_repo
            .delete_by_id(deleted_id)
            .await
            .map_err(|e| format!("Failed to delete message {deleted_id}: {e}"))?;
    }

    if compact_anchor_deleted {
        let compact_repo = crate::state::get_compact_context_repository();
        compact_repo
            .delete_by_session_id(&session_id)
            .await
            .map_err(|e| {
                format!("Failed to delete compact context for session {session_id}: {e}")
            })?;
        let active = active_sessions.read().await;
        if let Some(session) = active.get(&session_id) {
            crate::agent::lifecycle::overwrite_compact_context(session, None).await;
        }
    }

    let remove_event = crate::agent::events::AgentEvent::MessagesRemoved {
        session_id: session_id.clone(),
        message_ids: plan.deleted_message_ids.clone(),
    };
    if let Err(error) = dispatcher.emit_agent_event(remove_event) {
        log::warn!("Failed to emit MessagesRemoved for session {session_id}: {error}");
    }

    log::info!(
        "Edited user message for session {session_id}: removed {} message(s) from {} onward",
        plan.deleted_message_ids.len(),
        plan.edited_message_id
    );

    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::MCPContent;
    use crate::models::chat::{Message, MessageSource};

    fn msg(id: &str, role: &str) -> Message {
        Message {
            id: id.to_string(),
            session_id: "s1".to_string(),
            role: role.to_string(),
            content: vec![MCPContent::Text {
                text: format!("text-{id}"),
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
            created_at: 1,
            updated_at: 1,
            source: None,
            error: None,
            metadata: None,
        }
    }

    fn synthetic_user(id: &str) -> Message {
        let mut message = msg(id, "user");
        message.source = Some(MessageSource::SessionContext);
        message
    }

    #[test]
    fn plans_edit_and_every_later_message() {
        let messages = vec![
            msg("u1", "user"),
            msg("a1", "assistant"),
            msg("u2", "user"),
            msg("a2", "assistant"),
            msg("t2", "tool"),
        ];
        let plan = plan_edit_user_message(&messages, "u2").expect("plan");
        assert_eq!(plan.edited_message_id, "u2");
        assert_eq!(
            plan.deleted_message_ids,
            vec!["u2".to_string(), "a2".to_string(), "t2".to_string()]
        );
    }

    #[test]
    fn plans_edit_of_last_user_message() {
        let messages = vec![msg("u1", "user"), msg("a1", "assistant"), msg("u2", "user")];
        let plan = plan_edit_user_message(&messages, "u2").expect("plan");
        assert_eq!(plan.deleted_message_ids, vec!["u2".to_string()]);
    }

    #[test]
    fn rejects_unknown_message_id() {
        let messages = vec![msg("u1", "user")];
        let err = plan_edit_user_message(&messages, "nope").expect_err("must fail");
        assert!(err.contains("not part of the session transcript"), "{err}");
    }

    #[test]
    fn rejects_assistant_message() {
        let messages = vec![msg("u1", "user"), msg("a1", "assistant")];
        let err = plan_edit_user_message(&messages, "a1").expect_err("must fail");
        assert!(err.contains("not an external user message"), "{err}");
    }

    #[test]
    fn rejects_synthetic_user_message() {
        let messages = vec![synthetic_user("syn")];
        let err = plan_edit_user_message(&messages, "syn").expect_err("must fail");
        assert!(err.contains("not an external user message"), "{err}");
    }
}
