//! Guarantee pending user prompts survive compaction settle/resume.

use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::{AgentSession, CompactionResumeAction};
use crate::mcp::MCPServiceProxyManager;
use crate::models::chat::Message;
use crate::models::pending::PendingQueueItem;
use crate::repositories::message_repository::MessageRepository;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionStatus;
use crate::services::MessageService;
use crate::state::get_message_repository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// How to continue after compaction settles when waiters may be queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompactPendingContinueKind {
    /// No pending continuation needed.
    None,
    /// Resume LLM completion (claims pending at turn start via `process_pending_messages`).
    ResumeCompletion,
    /// Session is Idle/Paused; start a workflow from the first queued prompt.
    StartFromPending,
}

/// Decide how to continue after compaction settles.
///
/// - Preflight `ResumeCompletion` always resumes (pending is claimed inside
///   `request_llm_completion` → `process_pending_messages`).
/// - Manual `Nothing` with waiters: only Idle/Paused need an explicit start.
///   Busy/Queued already have a turn that will claim pending via their own
///   lifecycle (`process_pending_messages` / finish-window continue).
pub fn compact_pending_continue_kind(
    resume_action: &CompactionResumeAction,
    status: SessionStatus,
    has_pending: bool,
) -> CompactPendingContinueKind {
    match resume_action {
        CompactionResumeAction::ResumeCompletion => CompactPendingContinueKind::ResumeCompletion,
        CompactionResumeAction::Nothing => {
            if !has_pending {
                return CompactPendingContinueKind::None;
            }
            match status {
                SessionStatus::Idle | SessionStatus::Paused => {
                    CompactPendingContinueKind::StartFromPending
                }
                SessionStatus::Busy
                | SessionStatus::Queued
                | SessionStatus::Error
                | SessionStatus::Provisioning => CompactPendingContinueKind::None,
            }
        }
    }
}

/// After compaction settles, continue so queued user prompts are not orphaned.
///
/// Preflight resume still spawns LLM completion. Manual settle only starts a
/// turn when the session is Idle/Paused with waiters; Busy/Queued leave
/// claiming to the existing workflow.
pub async fn continue_pending_after_compaction(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &Arc<dyn AgentEventDispatcher>,
    session_id: &str,
    resume_action: CompactionResumeAction,
    spawn_resume_completion: impl FnOnce(),
) -> Result<(), String> {
    continue_pending_after_compaction_with(
        active_sessions,
        session_id,
        resume_action,
        spawn_resume_completion,
        || {
            start_workflow_from_pending_queue(
                session_repo,
                active_sessions,
                proxy_manager,
                dispatcher,
                session_id,
            )
        },
    )
    .await
}

pub async fn continue_pending_after_compaction_with<F, Fut>(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    resume_action: CompactionResumeAction,
    spawn_resume_completion: impl FnOnce(),
    start_from_pending: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
{
    let (status, has_pending) = {
        let active = active_sessions.read().await;
        let Some(session) = active.get(session_id) else {
            return Ok(());
        };
        let status = session.metadata.status.clone();
        let has_pending = session.pending_events.read().await.count() > 0;
        (status, has_pending)
    };

    match compact_pending_continue_kind(&resume_action, status, has_pending) {
        CompactPendingContinueKind::None => Ok(()),
        CompactPendingContinueKind::ResumeCompletion => {
            log::info!(
                "▶️ Continuing after compaction via resumed LLM completion for session {} (pending={})",
                session_id,
                has_pending
            );
            spawn_resume_completion();
            Ok(())
        }
        CompactPendingContinueKind::StartFromPending => {
            log::info!(
                "▶️ Starting workflow from pending queue after manual compaction for session {}",
                session_id
            );
            start_from_pending().await
        }
    }
}

pub(crate) async fn start_workflow_from_pending_queue(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &Arc<dyn AgentEventDispatcher>,
    session_id: &str,
) -> Result<(), String> {
    let pending_ids = {
        let sessions = active_sessions.read().await;
        let Some(session) = sessions.get(session_id) else {
            return Ok(());
        };
        let ids = session.pending_events.read().await.message_ids();
        ids
    };
    if pending_ids.is_empty() {
        return Ok(());
    }

    // Load bodies before claiming ownership so a lookup failure leaves the queue intact.
    let loaded_messages = get_message_repository()
        .get_by_ids(pending_ids.clone())
        .await
        .map_err(|error| error.to_string())?;
    let mut messages_by_id: HashMap<String, Message> = loaded_messages
        .into_iter()
        .map(|message| (message.id.clone(), message))
        .collect();

    // Take only the snapshotted IDs. Waiters that arrived during the DB load stay queued.
    // The taken events carry each prompt's original tier (#3804).
    let taken = crate::agent::pending_queue::take_pending_message_ids(
        active_sessions,
        session_id,
        &pending_ids,
    )
    .await?;
    if taken.is_empty() {
        return Ok(());
    }

    let taken_items: Vec<PendingQueueItem> = taken
        .iter()
        .filter_map(|event| {
            messages_by_id
                .remove(event.message_id())
                .map(|message| PendingQueueItem {
                    message,
                    tier: event.tier(),
                })
        })
        .collect();

    // Any snapshotted ID that vanished from the messages table is already removed from
    // the durable index above; leave a warning so it is not silently forgotten.
    if taken_items.len() != taken.len() {
        let missing: Vec<&str> = taken
            .iter()
            .map(|event| event.message_id())
            .filter(|id| !taken_items.iter().any(|item| item.message.id == *id))
            .collect();
        log::warn!(
            "Dropped {} pending id(s) with missing message bodies while starting from queue for session {}: {:?}",
            missing.len(),
            session_id,
            missing
        );
    }

    let Some(first) = taken_items.first().cloned() else {
        return Ok(());
    };
    let rest: Vec<PendingQueueItem> = taken_items[1..].to_vec();

    if let Err(error) = crate::agent::workflow::start_workflow(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id.to_string(),
        first.message.clone(),
    )
    .await
    {
        let mut to_restore = vec![first];
        to_restore.extend(rest);
        crate::agent::pending_queue::restore_pending_messages_after_take(
            active_sessions,
            session_id,
            &to_restore,
        )
        .await;
        return Err(error);
    }

    for (index, item) in rest.iter().enumerate() {
        if let Err(error) = MessageService::queue_user_message_with_tier(
            active_sessions,
            dispatcher.as_ref(),
            session_id,
            &item.message,
            item.tier,
        )
        .await
        {
            let to_restore = rest[index..].to_vec();
            crate::agent::pending_queue::restore_pending_messages_after_take(
                active_sessions,
                session_id,
                &to_restore,
            )
            .await;
            return Err(error);
        }
    }

    let _ = crate::agent::pending_queue::emit_pending_queue_updated(
        active_sessions,
        dispatcher.as_ref(),
        session_id,
    )
    .await;

    Ok(())
}
