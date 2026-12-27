use crate::agent::events::{AgentEvent, AgentEventDispatcher};
use crate::agent::state::{AgentSession, ClaimScope, PendingEvent};
use crate::models::chat::Message;
use crate::models::pending::{PendingQueueItem, PendingTier};
use crate::repositories::message_repository::MessageRepository as MessageRepositoryTrait;
use crate::repositories::pending_queue_repository::PendingQueueRepository;
use crate::state::{get_message_repository, get_pending_queue_repository};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::RwLock;

use super::restore::{
    load_messages_by_ids, restore_front_pending_message, restore_front_pending_messages,
};

pub async fn emit_pending_queue_updated(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<(), String> {
    let messages = list_pending_messages(active_sessions, session_id).await?;
    let event = AgentEvent::PendingQueueUpdated {
        session_id: session_id.to_string(),
        messages,
    };
    dispatcher
        .emit_agent_event(event)
        .map_err(|e| format!("Failed to emit PendingQueueUpdated: {e}"))
}

pub(crate) async fn emit_message_added(
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    message: &Message,
) -> Result<(), String> {
    let event = AgentEvent::MessageAdded {
        session_id: session_id.to_string(),
        message: Box::new(message.clone()),
    };
    dispatcher
        .emit_agent_event(event)
        .map_err(|e| format!("Failed to emit MessageAdded: {e}"))
}

pub(crate) async fn push_message_to_session_cache(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    message: &Message,
) {
    let sessions = active_sessions.read().await;
    if let Some(session) = sessions.get(session_id) {
        let mut cache = session.messages.write().await;
        if !cache.iter().any(|m| m.id == message.id) {
            cache.push(message.clone());
            crate::agent::state::enforce_cached_message_limit(&mut cache);
        }
    }
}

/// Waiting queue snapshot in claim order (Tier 2 ahead of Tier 1, FIFO within
/// a tier) with message bodies — the #3804 wire contract.
pub async fn list_pending_messages(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Result<Vec<PendingQueueItem>, String> {
    // (id, tier) pairs in claim order: live manager first, durable index fallback.
    let entries = {
        let sessions = active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            session.pending_events.read().await.entries()
        } else {
            // Session may not be active yet; fall back to durable index.
            let db_entries = get_pending_queue_repository()
                .list_by_session(session_id)
                .await
                .map_err(|e| e.to_string())?;
            db_entries
                .into_iter()
                .map(|e| (e.message_id, e.tier))
                .collect()
        }
    };

    if entries.is_empty() {
        return Ok(Vec::new());
    }

    let ids: Vec<String> = entries.iter().map(|(id, _)| id.clone()).collect();
    let messages = load_messages_by_ids(ids).await?;
    let mut messages_by_id: HashMap<String, Message> = messages
        .into_iter()
        .map(|message| (message.id.clone(), message))
        .collect();

    Ok(entries
        .into_iter()
        .filter_map(|(id, tier)| {
            messages_by_id
                .remove(&id)
                .map(|message| PendingQueueItem { message, tier })
        })
        .collect())
}

/// Persist a waiting user prompt without touching the active LLM context cache.
/// Default tier: Tier 1 (`Idle`, "When idle").
pub async fn enqueue_pending_user_message(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    user_message: &Message,
) -> Result<(), String> {
    enqueue_pending_user_message_with_tier(
        active_sessions,
        dispatcher,
        session_id,
        user_message,
        PendingTier::Idle,
    )
    .await
}

/// Same as [`enqueue_pending_user_message`] with an explicit waiting tier (#3804).
pub async fn enqueue_pending_user_message_with_tier(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    user_message: &Message,
    tier: PendingTier,
) -> Result<(), String> {
    {
        let sessions = active_sessions.read().await;
        let session = sessions
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {session_id}"))?;
        let mut pending = session.pending_events.write().await;
        if pending.contains_message(&user_message.id) {
            return Ok(());
        }
        pending.add(crate::agent::state::PendingEvent::Message {
            id: user_message.id.clone(),
            tier,
        });
    }

    let message_repo = get_message_repository();
    // Only delete the messages-table row on index failure when this call created it.
    // Re-queue of an existing body must never destroy the durable message.
    let body_already_existed = match message_repo.get_by_ids(vec![user_message.id.clone()]).await {
        Ok(existing) => existing.into_iter().any(|row| row.id == user_message.id),
        Err(e) => {
            if let Some(session) = active_sessions.read().await.get(session_id) {
                let _ = session
                    .pending_events
                    .write()
                    .await
                    .remove_message(&user_message.id);
            }
            return Err(format!("Failed to check queued message existence: {e}"));
        }
    };

    if let Err(e) = message_repo.insert(user_message).await {
        if let Some(session) = active_sessions.read().await.get(session_id) {
            let _ = session
                .pending_events
                .write()
                .await
                .remove_message(&user_message.id);
        }
        return Err(format!("Failed to persist queued message: {e}"));
    }

    if let Err(e) = get_pending_queue_repository()
        .enqueue_with_tier(session_id, &user_message.id, user_message.created_at, tier)
        .await
    {
        if !body_already_existed {
            if let Err(cleanup_err) = message_repo.delete_by_id(&user_message.id).await {
                log::error!(
                    "Failed to delete orphaned queued message {}: {cleanup_err}",
                    user_message.id
                );
            }
        }
        if let Some(session) = active_sessions.read().await.get(session_id) {
            let _ = session
                .pending_events
                .write()
                .await
                .remove_message(&user_message.id);
        }
        return Err(format!("Failed to persist pending queue index: {e}"));
    }

    log::info!(
        "Enqueued pending message {} for session {} (tier={:?})",
        user_message.id,
        session_id,
        tier
    );
    emit_pending_queue_updated(active_sessions, dispatcher, session_id).await?;
    Ok(())
}

/// Cancel a waiting prompt.
///
/// Takes ownership from the in-memory queue first so a concurrent claim cannot
/// promote the same id into the LLM cache while this path deletes the DB row
/// (TOCTOU). Durable delete runs in a transaction; on failure memory is restored.
pub async fn cancel_pending_message(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    message_id: &str,
) -> Result<bool, String> {
    let owned_tier = {
        let sessions = active_sessions.read().await;
        let Some(session) = sessions.get(session_id) else {
            return Err(format!("Session not found: {session_id}"));
        };
        let removed = session
            .pending_events
            .write()
            .await
            .remove_message(message_id);
        removed
    };

    let Some(owned_tier) = owned_tier else {
        // Already claimed or cancelled — do not delete a promoted message.
        return Ok(false);
    };

    match get_pending_queue_repository()
        .remove_index_and_message(message_id)
        .await
    {
        Ok(Some(_)) => {}
        Ok(None) => {
            // Index already gone; still try to drop a leftover message row.
            if let Err(e) = get_message_repository().delete_by_id(message_id).await {
                log::warn!("Cancel found no pending index for {message_id}; message delete: {e}");
            }
        }
        Err(e) => {
            restore_front_pending_message(
                active_sessions,
                session_id,
                PendingEvent::Message {
                    id: message_id.to_string(),
                    tier: owned_tier,
                },
            )
            .await;
            return Err(format!("Failed to delete cancelled pending message: {e}"));
        }
    }

    emit_pending_queue_updated(active_sessions, dispatcher, session_id).await?;
    Ok(true)
}

/// Take specific waiting message IDs out of memory and the durable index without
/// deleting message bodies or promoting into the active cache.
///
/// Only the provided IDs are removed; any waiters that arrived after the caller's
/// snapshot stay queued. Returns the taken events (id + original tier, #3804)
/// so callers can rebuild bodies and restore with [`restore_pending_messages_after_take`].
pub async fn take_pending_message_ids(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    message_ids: &[String],
) -> Result<Vec<PendingEvent>, String> {
    if message_ids.is_empty() {
        return Ok(Vec::new());
    }

    let taken = {
        let sessions = active_sessions.read().await;
        let Some(session) = sessions.get(session_id) else {
            return Ok(Vec::new());
        };
        let mut pending = session.pending_events.write().await;
        let mut taken_events = Vec::new();
        for message_id in message_ids {
            if let Some(tier) = pending.remove_message(message_id) {
                taken_events.push(PendingEvent::Message {
                    id: message_id.clone(),
                    tier,
                });
            }
        }
        taken_events
    };

    if taken.is_empty() {
        return Ok(Vec::new());
    }

    let queue_repo = get_pending_queue_repository();
    let mut removed_ok: Vec<PendingEvent> = Vec::new();
    for event in &taken {
        match queue_repo.remove(event.message_id()).await {
            Ok(()) => removed_ok.push(event.clone()),
            Err(error) => {
                log::error!(
                    "Failed to clear pending_queue index for taken message {} (session {}): {}",
                    event.message_id(),
                    session_id,
                    error
                );
                restore_front_pending_messages(active_sessions, session_id, &taken).await;
                let created_at = chrono::Utc::now().timestamp_millis();
                for restored in &removed_ok {
                    if let Err(restore_error) = queue_repo
                        .enqueue_with_tier(
                            session_id,
                            restored.message_id(),
                            created_at,
                            restored.tier(),
                        )
                        .await
                    {
                        log::error!(
                            "Failed to restore pending_queue index for {} (session {}) after take failure: {}",
                            restored.message_id(),
                            session_id,
                            restore_error
                        );
                    }
                }
                return Err(format!(
                    "Failed to clear pending_queue index for {}: {error}",
                    event.message_id()
                ));
            }
        }
    }

    Ok(taken)
}

/// Take all waiting message IDs out of memory and the durable index without
/// deleting message bodies or promoting into the active cache.
///
/// Used when starting a new workflow from queued prompts after Manual
/// compaction settles on an Idle/Paused session. Callers that fail after this
/// drain must restore via [`restore_pending_messages_after_take`].
pub async fn take_all_pending_message_ids(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Result<Vec<PendingEvent>, String> {
    let message_ids = {
        let sessions = active_sessions.read().await;
        let Some(session) = sessions.get(session_id) else {
            return Ok(Vec::new());
        };
        let ids = session.pending_events.read().await.message_ids();
        ids
    };
    take_pending_message_ids(active_sessions, session_id, &message_ids).await
}

/// Drop all waiting prompts (terminate / hard clear). Soft cancel preserves them.
pub async fn discard_all_pending_messages(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: Option<&dyn AgentEventDispatcher>,
    session_id: &str,
) -> Result<(), String> {
    let (message_ids, protected_ids) = {
        let sessions = active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            let pending_ids = session
                .pending_events
                .write()
                .await
                .drain_messages(ClaimScope::All);
            // Promoted prompts may still linger in pending_queue after docker
            // drain/start_workflow. Never delete ids already in the active
            // transcript cache — that is the Session-API first-bubble loss bug.
            let protected_ids: HashSet<String> = session
                .messages
                .read()
                .await
                .iter()
                .map(|message| message.id.clone())
                .collect();
            (pending_ids, protected_ids)
        } else {
            (Vec::new(), HashSet::new())
        }
    };

    let index_ids = get_pending_queue_repository()
        .remove_all_for_session(session_id)
        .await
        .map_err(|e| e.to_string())?;

    let mut delete_set: HashSet<String> = message_ids.into_iter().collect();
    delete_set.extend(index_ids);
    delete_set.retain(|message_id| !protected_ids.contains(message_id));

    let repo = get_message_repository();
    for msg_id in &delete_set {
        if let Err(e) = repo.delete_by_id(msg_id).await {
            log::error!("Failed to delete pending message {msg_id}: {e}");
        }
    }

    {
        let sessions = active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            let mut messages = session.messages.write().await;
            messages.retain(|m| !delete_set.contains(&m.id));
        }
    }

    if let Some(dispatcher) = dispatcher {
        emit_pending_queue_updated(active_sessions, dispatcher, session_id).await?;
    }

    Ok(())
}
