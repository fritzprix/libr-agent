use crate::agent::state::{AgentSession, PendingEvent};
use crate::models::chat::Message;
use crate::models::pending::PendingQueueItem;
use crate::repositories::pending_queue_repository::{PendingQueueEntry, PendingQueueRepository};
use crate::repositories::MessageRepository;
use crate::state::{get_message_repository, get_pending_queue_repository};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub(crate) async fn load_messages_by_ids(ids: Vec<String>) -> Result<Vec<Message>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let repo = get_message_repository();
    repo.get_by_ids(ids).await.map_err(|e| e.to_string())
}

pub(crate) async fn restore_index_entry(entry: &PendingQueueEntry) {
    if let Err(e) = get_pending_queue_repository()
        .enqueue_with_seq(
            &entry.session_id,
            &entry.message_id,
            entry.created_at,
            entry.queue_seq,
            entry.tier,
        )
        .await
    {
        log::error!(
            "Failed to restore pending index for {} (seq={}): {e}",
            entry.message_id,
            entry.queue_seq
        );
    }
}

pub(crate) async fn restore_front_pending_message(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    event: PendingEvent,
) {
    restore_front_pending_messages(active_sessions, session_id, &[event]).await;
}

pub(crate) async fn restore_front_pending_messages(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    events: &[PendingEvent],
) {
    if events.is_empty() {
        return;
    }

    let sessions = active_sessions.read().await;
    if let Some(session) = sessions.get(session_id) {
        let mut pending = session.pending_events.write().await;
        let missing: Vec<PendingEvent> = events
            .iter()
            .filter(|event| !pending.contains_message(event.message_id()))
            .cloned()
            .collect();
        pending.restore_front_pending_messages(&missing);
    }
}

/// Restore memory + durable index after [`take_all_pending_message_ids`] when a
/// subsequent workflow start fails, so waiters are not permanently dropped.
/// Tiers survive the restore: each item is re-inserted with its original tier.
pub async fn restore_pending_messages_after_take(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    items: &[PendingQueueItem],
) {
    if items.is_empty() {
        return;
    }

    let events: Vec<PendingEvent> = items
        .iter()
        .map(|item| PendingEvent::Message {
            id: item.message.id.clone(),
            tier: item.tier,
        })
        .collect();
    restore_front_pending_messages(active_sessions, session_id, &events).await;

    let queue_repo = get_pending_queue_repository();
    for item in items {
        if let Err(error) = queue_repo
            .enqueue_with_tier(
                session_id,
                &item.message.id,
                item.message.created_at,
                item.tier,
            )
            .await
        {
            log::error!(
                "Failed to restore pending_queue index for {} (session {}): {}",
                item.message.id,
                session_id,
                error
            );
        }
    }
}
