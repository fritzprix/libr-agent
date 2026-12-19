//! Prompt-token checkpoint maintenance for compacted sessions: stale
//! checkpoint clearing on the retained message tail (issue #3669 split of
//! `persistence.rs`).

use crate::agent::state::AgentSession;
use crate::models::chat::Message;
use crate::repositories::MessageRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

fn clear_message_prompt_token_checkpoint(message: &mut Message) -> bool {
    let mut changed = false;

    if message.prompt_tokens.take().is_some() {
        changed = true;
    }

    if let Some(usage) = message
        .usage
        .as_mut()
        .and_then(|usage| usage.as_object_mut())
    {
        if usage.remove("promptTokens").is_some() {
            changed = true;
        }
    }

    changed
}

pub fn clear_message_prompt_token_checkpoint_for_testing(message: &mut Message) -> bool {
    clear_message_prompt_token_checkpoint(message)
}

pub(super) async fn invalidate_retained_tail_prompt_token_checkpoints(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    to_id: &str,
) -> Result<(), String> {
    let changed_messages = {
        let active = active_sessions.read().await;
        let Some(session) = active.get(session_id) else {
            return Ok(());
        };

        let messages = session.messages.read().await;
        let Some(to_idx) = messages.iter().position(|message| message.id == to_id) else {
            return Ok(());
        };

        messages
            .iter()
            .skip(to_idx.saturating_add(1))
            .filter_map(|message| {
                let mut updated_message = message.clone();
                if clear_message_prompt_token_checkpoint(&mut updated_message) {
                    Some(updated_message)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };

    if changed_messages.is_empty() {
        return Ok(());
    }

    crate::state::get_message_repository()
        .insert_many(changed_messages.clone())
        .await
        .map_err(|error| error.to_string())?;

    let changed_by_id = changed_messages
        .into_iter()
        .map(|message| (message.id.clone(), message))
        .collect::<HashMap<_, _>>();

    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return Ok(());
    };
    let mut messages = session.messages.write().await;
    for message in messages.iter_mut() {
        if let Some(updated_message) = changed_by_id.get(&message.id) {
            *message = updated_message.clone();
        }
    }

    Ok(())
}
