use crate::agent::concurrency::{acquire_queued_permit, ConcurrencyGate, QueuedPermitError};
use crate::agent::events::{AgentEvent, AgentEventDispatcher};
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Outcome of the per-turn active-permit guard (#3086 G1.1).
enum PermitGuard {
    /// The session holds (or just re-acquired) its active permit: request the LLM.
    Proceed,
    /// The session was cancelled while the permit was (re)acquired: skip the turn.
    Cancelled,
    /// The gate itself failed; surface the error instead of answering uncapped.
    Gate(String),
}

/// A `checkSession(wait=true)` that ends abnormally (child cancelled, wait
/// timed out) delivers its result without blocking on a full gate, so the Busy
/// caller is momentarily left without its active permit (#3086 G1.1). Before
/// the loop issues its next LLM request it must hold a permit again — this
/// guard re-acquires one, cancellably, at the single chokepoint every LLM
/// request passes through. Only a cancelled session continues without a
/// permit, and then the turn is skipped entirely.
///
/// Sessions that are not `Busy` (or gone) are left to the existing status
/// checks inside `request_llm_completion`: their permits are owned by the
/// lifecycle transitions, not by this guard.
///
/// While queued, the guard sets the session's in-memory `waiting_for_slot`
/// display flag and emits `WaitingForSlot` (#3435), so the UI can show the
/// queued visuals without the stored `busy` status changing. A free slot is
/// taken through `try_acquire_active_agent` first, so neither the flag nor an
/// event flickers when a slot is already available.
async fn ensure_active_permit_for_llm(
    gate: &ConcurrencyGate,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    dispatcher: &dyn AgentEventDispatcher,
) -> PermitGuard {
    // #3086 G2.5: a single map read answers "gone / not Busy / permit held /
    // permit missing" — the previous extra `session_cancel_token` lookup was
    // a redundant second read of the same state.
    {
        let active = active_sessions.read().await;
        match active.get(session_id) {
            Some(session)
                if session.active_permit.is_some()
                    || session.metadata.status != SessionStatus::Busy =>
            {
                return PermitGuard::Proceed
            }
            Some(_) => {}
            None => return PermitGuard::Proceed,
        }
    }
    // #3435: try the free-slot path first — no flag, no event — and only a
    // real queue wait is announced.
    if let Some(permit) = gate.try_acquire_active_agent() {
        let mut active = active_sessions.write().await;
        match active.get_mut(session_id) {
            Some(session)
                if session.metadata.status == SessionStatus::Busy
                    && session.active_permit.is_none() =>
            {
                session.active_permit = Some(permit);
                drop(active);
                log::info!(
                    "Re-acquired the active concurrency permit for session {} before its next LLM turn (#3086).",
                    session_id
                );
                return PermitGuard::Proceed;
            }
            _ => {
                // Status changed or a permit appeared in the meantime: the
                // freshly acquired permit drops here and returns to the gate.
                drop(active);
                return PermitGuard::Proceed;
            }
        }
    }
    // No slot free: announce the queued display state, then queue cancellably.
    announce_waiting_for_slot(active_sessions, session_id, dispatcher, true).await;
    match acquire_queued_permit(gate, active_sessions, session_id).await {
        Ok(permit) => {
            let mut active = active_sessions.write().await;
            match active.get_mut(session_id) {
                Some(session)
                    if session.metadata.status == SessionStatus::Busy
                        && session.active_permit.is_none() =>
                {
                    session.active_permit = Some(permit);
                    drop(active);
                    announce_waiting_for_slot(active_sessions, session_id, dispatcher, false).await;
                    log::info!(
                        "Re-acquired the active concurrency permit for session {} before its next LLM turn (#3086).",
                        session_id
                    );
                    PermitGuard::Proceed
                }
                _ => {
                    // Status changed or a permit appeared while we were queued:
                    // the freshly acquired permit drops here and returns to the gate.
                    drop(active);
                    announce_waiting_for_slot(active_sessions, session_id, dispatcher, false).await;
                    PermitGuard::Proceed
                }
            }
        }
        Err(QueuedPermitError::Cancelled) => {
            announce_waiting_for_slot(active_sessions, session_id, dispatcher, false).await;
            log::info!(
                "Session {} was cancelled while re-acquiring its concurrency permit; skipping its next LLM turn (#3086).",
                session_id
            );
            PermitGuard::Cancelled
        }
        // #3435: the session vanished mid-wait — clear any lingering display
        // flag so a stale `waitingForSlot: true` cannot survive it.
        Err(QueuedPermitError::MissingSession) => {
            announce_waiting_for_slot(active_sessions, session_id, dispatcher, false).await;
            PermitGuard::Proceed
        }
        Err(QueuedPermitError::Gate(error)) => {
            announce_waiting_for_slot(active_sessions, session_id, dispatcher, false).await;
            PermitGuard::Gate(error)
        }
    }
}

/// Sets or clears the in-memory `waiting_for_slot` display flag (#3435) and
/// emits `WaitingForSlot` when the flag changes. The `false` emit is
/// unconditional on every wait end so the UI can never keep a stale `true` —
/// by then the session may even be gone from the map.
async fn announce_waiting_for_slot(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    dispatcher: &dyn AgentEventDispatcher,
    waiting: bool,
) {
    let changed = {
        let mut active = active_sessions.write().await;
        match active.get_mut(session_id) {
            Some(session) if session.waiting_for_slot != waiting => {
                session.waiting_for_slot = waiting;
                true
            }
            _ => false,
        }
    };
    if changed || !waiting {
        let _ = dispatcher.emit_agent_event(AgentEvent::WaitingForSlot {
            session_id: session_id.to_string(),
            waiting_for_slot: waiting,
        });
    }
}

pub async fn request_llm_completion_with_recovery(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
) -> Result<(), String> {
    match ensure_active_permit_for_llm(
        crate::state::get_concurrency_gate(),
        active_sessions,
        &session_id,
        dispatcher,
    )
    .await
    {
        PermitGuard::Proceed => {}
        PermitGuard::Cancelled => return Ok(()),
        PermitGuard::Gate(error) => return Err(error),
    }
    match super::request::request_llm_completion(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id.clone(),
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(error) => {
            let outcome = crate::agent::llm::handle_llm_error_with_outcome(
                session_repo,
                active_sessions,
                dispatcher,
                session_id,
                error.clone(),
            )
            .await?;
            crate::agent::llm::completion_result_from_error_handling_outcome(outcome, error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::state::{build_test_session, AgentSession};

    fn agent_session(session_id: &str, status: SessionStatus) -> AgentSession {
        // #3086 G2.5: reuse the crate-wide minimal session builder instead of
        // hand-copying every `AgentSession` field here.
        let mut session = build_test_session(session_id);
        session.metadata.status = status;
        session
    }

    async fn holds_permit(
        sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        session_id: &str,
    ) -> bool {
        sessions
            .read()
            .await
            .get(session_id)
            .is_some_and(|session| session.active_permit.is_some())
    }

    /// #3435: records the `WaitingForSlot` events a guard emits.
    #[derive(Default)]
    struct WaitingEventRecorder {
        events: std::sync::Mutex<Vec<(String, bool)>>,
    }

    impl AgentEventDispatcher for WaitingEventRecorder {
        fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
            if let AgentEvent::WaitingForSlot {
                session_id,
                waiting_for_slot,
            } = event
            {
                self.events
                    .lock()
                    .expect("events lock")
                    .push((session_id, waiting_for_slot));
            }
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

    fn waiting_events(recorder: &WaitingEventRecorder) -> Vec<(String, bool)> {
        recorder.events.lock().expect("events lock").clone()
    }

    async fn waiting_flag(
        sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        session_id: &str,
    ) -> bool {
        sessions
            .read()
            .await
            .get(session_id)
            .is_some_and(|session| session.waiting_for_slot)
    }

    /// G1.1: a Busy session whose permit was lost (the child-cancelled /
    /// gate-full wait path) re-acquires an active permit before its next LLM
    /// turn.
    #[tokio::test]
    async fn guard_reacquires_lost_permit_for_busy_session() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            agent_session("caller", SessionStatus::Busy),
        )])));

        assert!(matches!(
            ensure_active_permit_for_llm(
                &gate,
                &sessions,
                "caller",
                &WaitingEventRecorder::default()
            )
            .await,
            PermitGuard::Proceed
        ));
        assert!(holds_permit(&sessions, "caller").await);
    }

    /// G1.1 boundary: with the gate full the guard queues for the slot
    /// instead of proceeding uncapped; releasing the holder lets it through.
    #[tokio::test]
    async fn guard_queues_until_a_slot_frees_instead_of_proceeding_uncapped() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let holder = gate.acquire_active_agent().await.unwrap();
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            agent_session("caller", SessionStatus::Busy),
        )])));

        // Deterministic: the guard cannot hold a permit while the only slot is
        // taken, so a queued guard must leave the session permitless.
        let gate = Arc::new(gate);
        let gate_for_guard = Arc::clone(&gate);
        let sessions_for_guard = Arc::clone(&sessions);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let guard = tokio::spawn(async move {
            // Event: the task is confirmed running before the test observes
            // its state (no bare sleep/yield races).
            let _ = entered_tx.send(());
            ensure_active_permit_for_llm(
                &gate_for_guard,
                &sessions_for_guard,
                "caller",
                &WaitingEventRecorder::default(),
            )
            .await
        });
        entered_rx.await.expect("guard task started");
        // `#[tokio::test]` runs on the current-thread runtime: after one
        // yield the guard task has run until its first blocking await — the
        // full gate's semaphore acquire — so it is provably queued, not
        // handed a permit.
        tokio::task::yield_now().await;
        assert!(
            !holds_permit(&sessions, "caller").await,
            "a queued guard must not hand out a permit while the gate is full"
        );

        drop(holder);
        assert!(matches!(guard.await.unwrap(), PermitGuard::Proceed));
        assert!(holds_permit(&sessions, "caller").await);
    }

    /// G1.1: only a cancelled session continues without a permit — and then
    /// the guard skips its LLM turn.
    #[tokio::test]
    async fn guard_skips_llm_turn_for_cancelled_session_without_permit() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let _holder = gate.acquire_active_agent().await.unwrap();
        let session = agent_session("caller", SessionStatus::Busy);
        session.cancellation_token.cancel();
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            session,
        )])));

        assert!(matches!(
            ensure_active_permit_for_llm(
                &gate,
                &sessions,
                "caller",
                &WaitingEventRecorder::default()
            )
            .await,
            PermitGuard::Cancelled
        ));
        assert!(!holds_permit(&sessions, "caller").await);
    }

    /// A session that is not `Busy` is left to the existing status checks: the
    /// guard proceeds without touching permits.
    #[tokio::test]
    async fn guard_leaves_non_busy_sessions_to_existing_checks() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let _holder = gate.acquire_active_agent().await.unwrap();
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            agent_session("caller", SessionStatus::Paused),
        )])));

        assert!(matches!(
            ensure_active_permit_for_llm(
                &gate,
                &sessions,
                "caller",
                &WaitingEventRecorder::default()
            )
            .await,
            PermitGuard::Proceed
        ));
        assert!(!holds_permit(&sessions, "caller").await);
    }

    /// While the permit is still held the guard is a no-op fast path.
    #[tokio::test]
    async fn guard_is_noop_while_permit_held() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let permit = gate.acquire_active_agent().await.unwrap();
        let mut session = agent_session("caller", SessionStatus::Busy);
        session.active_permit = Some(permit);
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            session,
        )])));

        assert!(matches!(
            ensure_active_permit_for_llm(
                &gate,
                &sessions,
                "caller",
                &WaitingEventRecorder::default()
            )
            .await,
            PermitGuard::Proceed
        ));
        assert!(
            holds_permit(&sessions, "caller").await,
            "the guard must not drop a held permit"
        );
    }

    /// #3435: with a slot already free the guard takes it through
    /// `try_acquire_active_agent` without setting the display flag or
    /// emitting a waiting event.
    #[tokio::test]
    async fn guard_free_slot_path_never_announces_waiting() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            agent_session("caller", SessionStatus::Busy),
        )])));
        let recorder = WaitingEventRecorder::default();

        assert!(matches!(
            ensure_active_permit_for_llm(&gate, &sessions, "caller", &recorder).await,
            PermitGuard::Proceed
        ));
        assert!(holds_permit(&sessions, "caller").await);
        assert!(
            !waiting_flag(&sessions, "caller").await,
            "the free-slot path must not set the display flag"
        );
        assert!(
            waiting_events(&recorder).is_empty(),
            "the free-slot path must not emit waiting events"
        );
    }

    /// #3435: a real queue wait sets the flag and emits `waitingForSlot:
    /// true`; when the slot frees, the guard takes the permit, clears the
    /// flag, emits `waitingForSlot: false`, and proceeds to the LLM request.
    #[tokio::test]
    async fn guard_queued_wait_announces_until_slot_frees() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let holder = gate.acquire_active_agent().await.unwrap();
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            agent_session("caller", SessionStatus::Busy),
        )])));
        let recorder = Arc::new(WaitingEventRecorder::default());

        // Deterministic task handoff, same shape as the queued-guard test
        // above: the task runs until its first blocking await (the full
        // gate's semaphore acquire), so it is provably queued here.
        let gate = Arc::new(gate);
        let gate_for_guard = Arc::clone(&gate);
        let sessions_for_guard = Arc::clone(&sessions);
        let recorder_for_guard = Arc::clone(&recorder);
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel::<()>();
        let guard = tokio::spawn(async move {
            let _ = entered_tx.send(());
            ensure_active_permit_for_llm(
                &gate_for_guard,
                &sessions_for_guard,
                "caller",
                &*recorder_for_guard,
            )
            .await
        });
        entered_rx.await.expect("guard task started");
        tokio::task::yield_now().await;

        assert!(
            waiting_flag(&sessions, "caller").await,
            "a queued guard must set the display flag"
        );
        assert_eq!(
            waiting_events(&recorder),
            vec![("caller".to_string(), true)],
            "the queue wait must emit waitingForSlot: true exactly once"
        );

        drop(holder);
        assert!(matches!(guard.await.unwrap(), PermitGuard::Proceed));
        assert!(holds_permit(&sessions, "caller").await);
        assert!(
            !waiting_flag(&sessions, "caller").await,
            "the flag must be cleared when the wait ends"
        );
        assert_eq!(
            waiting_events(&recorder),
            vec![("caller".to_string(), true), ("caller".to_string(), false)],
            "the wait end must emit waitingForSlot: false"
        );
    }

    /// #3435: a session cancelled during the wait clears the flag and emits
    /// `waitingForSlot: false`.
    #[tokio::test]
    async fn guard_cancelled_wait_clears_flag_and_emits_false() {
        let gate = ConcurrencyGate::new(1, 4, 10, 20);
        let _holder = gate.acquire_active_agent().await.unwrap();
        let session = agent_session("caller", SessionStatus::Busy);
        session.cancellation_token.cancel();
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "caller".to_string(),
            session,
        )])));
        let recorder = WaitingEventRecorder::default();

        assert!(matches!(
            ensure_active_permit_for_llm(&gate, &sessions, "caller", &recorder).await,
            PermitGuard::Cancelled
        ));
        assert!(
            !waiting_flag(&sessions, "caller").await,
            "cancellation must clear the display flag"
        );
        assert_eq!(
            waiting_events(&recorder),
            vec![("caller".to_string(), true), ("caller".to_string(), false)],
            "the cancelled wait must announce its end"
        );
    }
}
