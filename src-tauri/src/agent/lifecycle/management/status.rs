use crate::agent::events::{AgentEvent, AgentEventDispatcher};
use crate::agent::state::{AgentSession, SessionStatusTransition};
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub async fn update_session_status_with_reason_and_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    status: SessionStatus,
    reason: &str,
) -> Result<(), String> {
    apply_session_status(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        status,
        Some(reason),
        TransitionGuard::Always,
    )
    .await
    .map(|_| ())
}

/// Sets `Error` with `reason` for a session that may not be loaded in memory (for example when
/// loading it failed). Loaded sessions take the normal status transition. A `Busy` session is
/// not changed: its running workflow owns the status.
pub async fn record_session_error_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    reason: &str,
) -> Result<(), String> {
    {
        // Keep the lock until the write: a concurrent resume must not load the session between
        // the check and the write.
        let active = active_sessions.write().await;
        match active.get(session_id) {
            Some(session) if session.metadata.status == SessionStatus::Busy => {
                log::info!(
                    "Session {} is running; not setting Error for: {}",
                    session_id,
                    reason
                );
                return Ok(());
            }
            Some(_) => {}
            None => {
                session_repo
                    .update_status(session_id, SessionStatus::Error, Some(reason))
                    .await
                    .map_err(|error| format!("Failed to update session status: {}", error))?;
                drop(active);
                return emit_unloaded_session_error(dispatcher, session_id, reason);
            }
        }
    }

    apply_session_status(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        SessionStatus::Error,
        Some(reason),
        TransitionGuard::UnlessBusy,
    )
    .await
    .map(|_| ())
}

fn emit_unloaded_session_error(
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    reason: &str,
) -> Result<(), String> {
    wake_status_waiters(session_id);
    dispatcher.emit_agent_event(AgentEvent::StatusChanged {
        session_id: session_id.to_string(),
        status: SessionStatus::Error,
        status_reason: Some(reason.to_string()),
    })
}

pub async fn update_session_status_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    status: SessionStatus,
) -> Result<(), String> {
    // Debug e2e pin (#3601): while a session state hold is active the live
    // pipeline must not move the pinned status away from the snapshot screen.
    if crate::server::e2e_control::session_state::is_session_state_held(session_id) {
        return Ok(());
    }
    apply_session_status(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        status,
        None,
        TransitionGuard::Always,
    )
    .await
    .map(|_| ())
}

/// Moves a `Queued` session to `Busy` for the task that owns the session. Returns
/// `Ok(false)` and drops that permit when the session is no longer `Queued` (for example a failed
/// resume set `Error` meanwhile); its status and reason stay, and the work must not start.
pub async fn promote_queued_session_to_busy_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<bool, String> {
    apply_session_status(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        SessionStatus::Busy,
        None,
        TransitionGuard::OnlyFromQueued,
    )
    .await
}

/// Condition that [`apply_session_status`] checks under the session's transition lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TransitionGuard {
    Always,
    /// A `Busy` session keeps its status and permit.
    UnlessBusy,
    /// Only a `Queued` session changes. Otherwise the permit of a session that is not `Busy`
    /// is given back.
    OnlyFromQueued,
}

/// Returns `Ok(false)` without a change when `guard` does not allow it for the status that the
/// session has once the transition lock is held.
async fn apply_session_status(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    status: SessionStatus,
    reason: Option<&str>,
    guard: TransitionGuard,
) -> Result<bool, String> {
    // Per-provider LLM slots are acquired lazily by the rust_executor before
    // each HTTP call and held by the `Busy` session across its tool ↔ LLM turns
    // (#3538). This function owns their release: anything that is not `Busy`
    // (Idle / Error / Paused) gives the slot back below.

    let (initial_status, transition_lock, transition_handle) = {
        let active = active_sessions.read().await;
        let session = active
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        (
            session.metadata.status.clone(),
            Arc::clone(&session.transition_lock),
            Arc::clone(&session.status_transition),
        )
    };
    let _transition_guard = transition_lock.lock().await;

    let prev_status = {
        let active = active_sessions.read().await;
        let session = active
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        if session.metadata.status != initial_status {
            session.metadata.status.clone()
        } else {
            initial_status
        }
    };
    let allowed = match guard {
        TransitionGuard::Always => true,
        TransitionGuard::UnlessBusy => prev_status != SessionStatus::Busy,
        TransitionGuard::OnlyFromQueued => prev_status == SessionStatus::Queued,
    };
    if !allowed {
        *transition_handle.write().await = None;
        log::info!(
            "Session {} is {:?}; not changing its status to {:?}",
            session_id,
            prev_status,
            status
        );
        return Ok(false);
    }

    *transition_handle.write().await = Some(SessionStatusTransition::ToStatus(status.clone()));

    let persist_result = session_repo
        .update_status(session_id, status.clone(), reason)
        .await;

    if let Err(error) = persist_result {
        *transition_handle.write().await = None;
        return Err(format!("Failed to update session status: {}", error));
    }

    // Update in-memory state
    let mut active = active_sessions.write().await;
    if let Some(session) = active.get_mut(session_id) {
        session.metadata.status = status.clone();
        session.metadata.status_reason = reason.map(str::to_string);
        // SP3: Update is_running based on status.
        // Busy means the workflow is active/running.
        session.is_running = status == SessionStatus::Busy;
        if status != SessionStatus::Busy {
            // The workflow is over, paused, or failed: give the provider slot
            // back now (#3538). The set of statuses that free it is exactly
            // "not Busy", so no future terminal status can leak a permit.
            session.provider_llm_permit = None;
            session.waiting_for_slot = false;
        }
    }
    *transition_handle.write().await = None;
    drop(active); // Release write lock before waking waiters.

    // SP1: Wake any tasks sleeping on this session's status change (e.g. awaitAgent).
    wake_status_waiters(session_id);

    // Emit status changed event
    let event = AgentEvent::StatusChanged {
        session_id: session_id.to_string(),
        status,
        status_reason: reason.map(str::to_string),
    };
    dispatcher.emit_agent_event(event)?;

    Ok(true)
}

fn wake_status_waiters(session_id: &str) {
    match crate::state::try_get_session_bus() {
        Some(bus) => bus.notify_status_change(session_id),
        None => log::warn!(
            "SessionBus not initialized; status waiters for session {} are not woken",
            session_id
        ),
    }
}

/// #3210 G1.1 — one rule for "Busy is stale". `is_running` is per process,
/// so a `Busy` session with no running workflow here is only a crash marker
/// when no other live backend serves this profile — the same condition
/// startup recovery checks before resetting Busy/Queued sessions (#2855).
/// With another live backend up, that Busy may be its running workflow and
/// must not be repaired or started from this process.
pub fn stale_busy_repair_allowed() -> bool {
    !crate::server::backend_descriptor::profile_has_other_backend()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::registry::ContextRegistry;
    use crate::repositories::InMemorySessionRepository;
    use crate::repositories::SessionMetadata;
    use std::sync::Mutex;

    #[derive(Default)]
    struct RecordingDispatcher {
        events: Mutex<Vec<AgentEvent>>,
    }

    impl AgentEventDispatcher for RecordingDispatcher {
        fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
            self.events.lock().expect("event lock").push(event);
            Ok(())
        }

        fn emit_compact_state(
            &self,
            _event: crate::agent::llm::types::CompactStateEvent,
        ) -> Result<(), String> {
            Ok(())
        }

        fn emit_completion_cancel(
            &self,
            _request: crate::agent::llm::types::CompletionCancelRequest,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_later_failure_replaces_the_old_status_reason_of_an_unloaded_session() {
        let repo: Arc<dyn SessionRepository> = Arc::new(InMemorySessionRepository::new());
        let session = SessionMetadata {
            status: SessionStatus::Error,
            status_reason: Some("container libr-old was removed".to_string()),
            forked_from: None,
            ..SessionMetadata::test_fixture("errored-session")
        };
        repo.upsert_session(&session).await.expect("upsert");
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        let dispatcher = RecordingDispatcher::default();

        let reason = crate::services::docker_provisioning::failure_reason(
            &session,
            "Cannot connect to the Docker daemon",
        );
        record_session_error_with_dispatcher(
            &repo,
            &active_sessions,
            &dispatcher,
            "errored-session",
            &reason,
        )
        .await
        .expect("record failure");

        let stored = repo
            .get_session("errored-session")
            .await
            .expect("get")
            .expect("session");
        assert_eq!(stored.status, SessionStatus::Error);
        assert_eq!(stored.status_reason.as_deref(), Some(reason.as_str()));
        assert!(reason.contains("Cannot connect to the Docker daemon"));

        let events = dispatcher.events.lock().expect("event lock").clone();
        assert_eq!(events.len(), 1);
        match &events[0] {
            AgentEvent::StatusChanged {
                session_id,
                status,
                status_reason,
            } => {
                assert_eq!(session_id, "errored-session");
                assert_eq!(*status, SessionStatus::Error);
                assert_eq!(status_reason.as_deref(), Some(reason.as_str()));
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }

    async fn running_session(
        session_id: &str,
    ) -> (
        Arc<dyn SessionRepository>,
        Arc<RwLock<HashMap<String, AgentSession>>>,
    ) {
        let repo: Arc<dyn SessionRepository> = Arc::new(InMemorySessionRepository::new());
        let session = SessionMetadata {
            status: SessionStatus::Busy,
            ..SessionMetadata::test_fixture(session_id)
        };
        repo.upsert_session(&session).await.expect("upsert");
        let mut loaded = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        loaded.is_running = true;
        let active_sessions = Arc::new(RwLock::new(HashMap::from([(
            session_id.to_string(),
            loaded,
        )])));
        (repo, active_sessions)
    }

    async fn assert_still_running(
        repo: &Arc<dyn SessionRepository>,
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        dispatcher: &RecordingDispatcher,
        session_id: &str,
    ) {
        let stored = repo
            .get_session(session_id)
            .await
            .expect("get")
            .expect("session");
        assert_eq!(stored.status, SessionStatus::Busy);
        assert_eq!(stored.status_reason, None);
        {
            let active = active_sessions.read().await;
            let loaded = active.get(session_id).expect("loaded session");
            assert_eq!(loaded.metadata.status, SessionStatus::Busy);
            assert!(loaded.is_running);
            assert!(loaded.status_transition.read().await.is_none());
        }
        assert!(dispatcher.events.lock().expect("event lock").is_empty());
    }

    #[tokio::test]
    async fn a_failure_does_not_change_a_running_session() {
        let (repo, active_sessions) = running_session("running-session").await;
        let dispatcher = RecordingDispatcher::default();

        record_session_error_with_dispatcher(
            &repo,
            &active_sessions,
            &dispatcher,
            "running-session",
            "No such container: libr-gone",
        )
        .await
        .expect("record failure");

        assert_still_running(&repo, &active_sessions, &dispatcher, "running-session").await;
    }

    #[tokio::test]
    async fn unless_busy_leaves_a_session_that_is_busy_under_the_transition_lock() {
        let (repo, active_sessions) = running_session("busy-session").await;
        let dispatcher = RecordingDispatcher::default();

        apply_session_status(
            &repo,
            &active_sessions,
            &dispatcher,
            "busy-session",
            SessionStatus::Error,
            Some("No such container: libr-gone"),
            TransitionGuard::UnlessBusy,
        )
        .await
        .expect("apply status");

        assert_still_running(&repo, &active_sessions, &dispatcher, "busy-session").await;
    }

    async fn queued_session(
        session_id: &str,
    ) -> (
        Arc<dyn SessionRepository>,
        Arc<RwLock<HashMap<String, AgentSession>>>,
    ) {
        let repo: Arc<dyn SessionRepository> = Arc::new(InMemorySessionRepository::new());
        let session = SessionMetadata {
            status: SessionStatus::Queued,
            ..SessionMetadata::test_fixture(session_id)
        };
        repo.upsert_session(&session).await.expect("upsert");
        let loaded = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        let active_sessions = Arc::new(RwLock::new(HashMap::from([(
            session_id.to_string(),
            loaded,
        )])));
        (repo, active_sessions)
    }

    #[tokio::test]
    async fn an_error_written_after_the_queued_check_is_not_replaced_by_busy() {
        let (repo, active_sessions) = queued_session("queued-session").await;
        let reason = "Docker runtime unavailable: No such container: libr-gone";
        let transition_lock = {
            let active = active_sessions.read().await;
            Arc::clone(
                &active
                    .get("queued-session")
                    .expect("loaded session")
                    .transition_lock,
            )
        };
        let held = transition_lock.lock().await;

        let dispatcher = Arc::new(RecordingDispatcher::default());
        let promotion = tokio::spawn({
            let repo = Arc::clone(&repo);
            let active_sessions = Arc::clone(&active_sessions);
            let dispatcher = Arc::clone(&dispatcher);
            async move {
                promote_queued_session_to_busy_with_dispatcher(
                    &repo,
                    &active_sessions,
                    dispatcher.as_ref(),
                    "queued-session",
                )
                .await
            }
        });
        const PROMOTION_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);
        let references_before = Arc::strong_count(&transition_lock);
        tokio::time::timeout(PROMOTION_WAIT_LIMIT, async {
            while Arc::strong_count(&transition_lock) == references_before {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the promotion reads the status and waits for the transition lock");
        assert!(!promotion.is_finished());

        // A failed resume writes Error before the Busy write.
        repo.update_status("queued-session", SessionStatus::Error, Some(reason))
            .await
            .expect("write error");
        {
            let mut active = active_sessions.write().await;
            let session = active.get_mut("queued-session").expect("loaded session");
            session.metadata.status = SessionStatus::Error;
            session.metadata.status_reason = Some(reason.to_string());
        }
        drop(held);

        let promoted = promotion.await.expect("join").expect("promote");

        assert!(!promoted, "the work must not start");
        let stored = repo
            .get_session("queued-session")
            .await
            .expect("get")
            .expect("session");
        assert_eq!(stored.status, SessionStatus::Error);
        assert_eq!(stored.status_reason.as_deref(), Some(reason));
        {
            let active = active_sessions.read().await;
            let loaded = active.get("queued-session").expect("loaded session");
            assert_eq!(loaded.metadata.status, SessionStatus::Error);
            assert_eq!(loaded.metadata.status_reason.as_deref(), Some(reason));
            assert!(!loaded.is_running);
            assert!(loaded.status_transition.read().await.is_none());
        }
        assert!(dispatcher.events.lock().expect("event lock").is_empty());
    }

    #[tokio::test]
    async fn a_queued_session_is_promoted_to_busy() {
        let (repo, active_sessions) = queued_session("promoted-session").await;
        let dispatcher = RecordingDispatcher::default();

        let promoted = promote_queued_session_to_busy_with_dispatcher(
            &repo,
            &active_sessions,
            &dispatcher,
            "promoted-session",
        )
        .await
        .expect("promote");

        assert!(promoted);
        let stored = repo
            .get_session("promoted-session")
            .await
            .expect("get")
            .expect("session");
        assert_eq!(stored.status, SessionStatus::Busy);
        let active = active_sessions.read().await;
        let loaded = active.get("promoted-session").expect("loaded session");
        assert_eq!(loaded.metadata.status, SessionStatus::Busy);
        assert!(loaded.is_running);
        let events = dispatcher.events.lock().expect("event lock").clone();
        assert!(matches!(
            events.as_slice(),
            [AgentEvent::StatusChanged {
                status: SessionStatus::Busy,
                ..
            }]
        ));
    }

    /// Leaving `Busy` gives the provider slot back (#3538): the session must not
    /// keep holding a slot that no workflow is left to release.
    #[tokio::test]
    async fn leaving_busy_releases_the_provider_slot() {
        let (repo, active_sessions) = running_session("slot-session").await;
        let dispatcher = RecordingDispatcher::default();
        let gate = crate::agent::concurrency::ConcurrencyGate::new(1, 1);
        let permit = gate
            .acquire_llm_request("slot-provider")
            .await
            .expect("provider slot");
        active_sessions
            .write()
            .await
            .get_mut("slot-session")
            .expect("loaded session")
            .provider_llm_permit = Some(permit);
        active_sessions
            .write()
            .await
            .get_mut("slot-session")
            .expect("loaded session")
            .waiting_for_slot = true;

        update_session_status_with_dispatcher(
            &repo,
            &active_sessions,
            &dispatcher,
            "slot-session",
            SessionStatus::Idle,
        )
        .await
        .expect("status update");

        let active = active_sessions.read().await;
        let loaded = active.get("slot-session").expect("loaded session");
        assert!(
            loaded.provider_llm_permit.is_none(),
            "an Idle session must not keep a provider slot"
        );
        assert!(
            !loaded.waiting_for_slot,
            "an Idle session must not keep the queued display flag"
        );
    }
}
