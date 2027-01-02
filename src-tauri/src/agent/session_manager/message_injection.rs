use super::AgentSessionManager;
use crate::agent::events::AgentEventDispatcher;
use crate::models::chat::Message;
use crate::repositories::pending_queue_repository::PendingQueueRepository;
use crate::repositories::SessionStatus;
use std::sync::Arc;

/// Why a message injection was queued instead of starting a workflow
/// (#3131 G1.3). The scheduled runner logs this so an operator can tell
/// which guard deferred the wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageInjectionDeferral {
    /// The session is currently running a turn.
    Busy,
    /// The session already holds a queued workflow.
    Queued,
    /// A status transition into Busy/Queued is mid-flight.
    StatusTransition,
    /// Compaction (Manual or Preflight) is in flight.
    CompactionInFlight,
}

impl MessageInjectionDeferral {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Busy => "session is Busy",
            Self::Queued => "session is Queued",
            Self::StatusTransition => "a status transition to Busy/Queued is in progress",
            Self::CompactionInFlight => "compaction is in flight",
        }
    }
}

/// Result of a message injection: whether a workflow started, and if not,
/// which guard deferred it (#3131 G1.3).
#[derive(Debug, Clone, Copy)]
pub struct MessageInjectionOutcome {
    pub workflow_started: bool,
    pub deferred_reason: Option<MessageInjectionDeferral>,
}

impl MessageInjectionOutcome {
    fn started() -> Self {
        Self {
            workflow_started: true,
            deferred_reason: None,
        }
    }

    fn deferred(reason: MessageInjectionDeferral) -> Self {
        Self {
            workflow_started: false,
            deferred_reason: Some(reason),
        }
    }
}

/// #3210 G1.1: the injection guard as a pure decision so the stale-`Busy`
/// rule and the other-backend case are testable without a live backend
/// record. `Some(deferral)` defers; `None` starts the workflow.
///
/// A production transition to Busy always sets `is_running` in the same step
/// (status.rs `apply_session_status`), so Busy with `is_running == false` is
/// stale *for this process*. It is repaired and started only when no other
/// live backend serves the profile (`stale_busy_repair_allowed`, same rule as
/// startup recovery, #2855); otherwise that Busy may be the other backend's
/// running workflow and the injection defers.
fn injection_start_decision(
    status: &SessionStatus,
    is_running: bool,
    is_transitioning_to_busy_or_queued: bool,
    compaction_in_flight: bool,
    stale_busy_repair_allowed: bool,
) -> Option<MessageInjectionDeferral> {
    // Guards keep the fixed order so the reported deferral reason stays
    // deterministic (#3131 G1.3).
    if *status == SessionStatus::Busy && is_running {
        Some(MessageInjectionDeferral::Busy)
    } else if *status == SessionStatus::Busy {
        if stale_busy_repair_allowed {
            None
        } else {
            Some(MessageInjectionDeferral::Busy)
        }
    } else if *status == SessionStatus::Queued {
        Some(MessageInjectionDeferral::Queued)
    } else if is_transitioning_to_busy_or_queued {
        Some(MessageInjectionDeferral::StatusTransition)
    } else if compaction_in_flight {
        Some(MessageInjectionDeferral::CompactionInFlight)
    } else {
        None
    }
}

/// Dispatcher-injected core of [`inject_messages`]: evaluates the deferral
/// guards, persists/enqueues the messages, and (when starting a workflow)
/// resets execution state, bumps the per-session workflow-execution id,
/// transitions to `Queued`, and emits `WorkflowStarted`.
///
/// Messages deferred into a busy session's pending queue wait in Tier 1
/// (`idle`); [`inject_messages_with_dispatcher_and_tier`] selects another
/// tier (#3859).
pub async fn inject_messages_with_dispatcher(
    session_repo: &Arc<dyn crate::repositories::SessionRepository>,
    active_sessions: &Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    proxy_manager: &Arc<crate::mcp::MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
    messages: Vec<Message>,
) -> Result<MessageInjectionOutcome, String> {
    inject_messages_with_dispatcher_and_tier(
        session_repo,
        active_sessions,
        proxy_manager,
        dispatcher,
        session_id,
        messages,
        crate::models::pending::PendingTier::Idle,
    )
    .await
}

/// [`inject_messages_with_dispatcher`] with an explicit waiting tier for
/// messages deferred into a busy session's pending queue (#3859):
/// `PendingTier::Immediate` (Tier 2) is claimed at the start of the next LLM
/// turn ahead of Tier 1 prompts.
pub async fn inject_messages_with_dispatcher_and_tier(
    session_repo: &Arc<dyn crate::repositories::SessionRepository>,
    active_sessions: &Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    proxy_manager: &Arc<crate::mcp::MCPServiceProxyManager>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: String,
    messages: Vec<Message>,
    tier: crate::models::pending::PendingTier,
) -> Result<MessageInjectionOutcome, String> {
    // Read the multi-backend rule outside the session lock (#3210).
    let repair_allowed = crate::agent::lifecycle::stale_busy_repair_allowed();
    let (should_trigger_workflow, deferred) = {
        let sessions = active_sessions.read().await;
        let session = sessions
            .get(&session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        let is_transitioning_to_busy_or_queued = {
            let trans = session.status_transition.read().await;
            matches!(
                trans.as_ref(),
                Some(crate::agent::state::SessionStatusTransition::ToStatus(
                    SessionStatus::Busy | SessionStatus::Queued
                ))
            )
        };
        // Compaction in flight (Manual or Preflight): queue into pending_events.
        // Starting a workflow here would reset_session_execution_state and clear
        // the in-flight compact.
        let compaction_in_flight = session.compaction.snapshot().await.is_in_flight();

        let decision = injection_start_decision(
            &session.metadata.status,
            session.is_running,
            is_transitioning_to_busy_or_queued,
            compaction_in_flight,
            repair_allowed,
        );
        if decision.is_none() && session.metadata.status == SessionStatus::Busy {
            log::warn!(
                "Repairing stale Busy status (no running workflow) while injecting into session {} (#3210)",
                session_id
            );
        }
        match decision {
            None => (true, None),
            Some(reason) => (false, Some(reason)),
        }
    };

    // #3276 G1.1: claim the start before the UserPromptSubmit hook runs. The
    // hook is an external plugin process and can take seconds; without the
    // claim a second injection in that window still sees `Idle` and would
    // start a second workflow. Marking the session as transitioning to
    // `Queued` (the state `injection_start_decision` already reads) makes any
    // concurrent injection defer with `StatusTransition`. The claim is
    // double-checked under the write lock so two injections cannot both claim.
    let mut should_start_workflow = should_trigger_workflow;
    let mut deferred_reason = deferred;
    // #3276 G2.1: the guard owns the claim from the moment it is set until
    // the controlled success path disarms it, so every other way out — error
    // returns and a dropped caller future — releases it too.
    let mut claim_guard = InjectionClaimGuard {
        active_sessions: Arc::clone(active_sessions),
        session_id: session_id.clone(),
        armed: false,
    };
    if should_start_workflow {
        let mut sessions = active_sessions.write().await;
        if let Some(session) = sessions.get_mut(&session_id) {
            let claimed_by_other = matches!(
                session.status_transition.read().await.as_ref(),
                Some(crate::agent::state::SessionStatusTransition::ToStatus(
                    SessionStatus::Busy | SessionStatus::Queued
                ))
            );
            if claimed_by_other {
                should_start_workflow = false;
                deferred_reason = Some(MessageInjectionDeferral::StatusTransition);
            } else {
                *session.status_transition.write().await = Some(
                    crate::agent::state::SessionStatusTransition::ToStatus(SessionStatus::Queued),
                );
                claim_guard.armed = true;
            }
        }
    }

    // UserPromptSubmit hook (#3268): a follow-up prompt that starts a workflow
    // runs the same hook as `start_workflow`. The dispatch happens before the
    // messages are persisted so a `block` decision stops the follow-up prompt
    // exactly like the first prompt: nothing is queued and the reason is
    // returned. Injections that do not start a workflow do not fire the hook.
    if should_start_workflow {
        // Only user messages contribute the prompt text, matching
        // `start_workflow`, which dispatches for one user message (#3276 S1.1).
        let prompt_text = messages
            .iter()
            .filter(|m| m.role == "user")
            .find_map(|m| {
                m.content.iter().find_map(|c| match c {
                    crate::mcp::types::MCPContent::Text { text } => Some(text.clone()),
                    _ => None,
                })
            })
            .unwrap_or_default();
        // On error the guard releases the claim on the way out (#3276 G2.1).
        crate::agent::workflow::start::dispatch_user_prompt_submit_hook(&session_id, &prompt_text)
            .await?;
    }

    // Delegate message persistence, caching, and event emission to MessageService
    // On error the guard releases the claim on the way out (#3276 G2.1).
    crate::services::MessageService::inject_messages_to_session_with_tier(
        active_sessions,
        dispatcher,
        &session_id,
        messages,
        should_start_workflow,
        tier,
    )
    .await?;

    if should_start_workflow {
        log::info!(
            "Triggering workflow after message injection for session: {}",
            session_id
        );

        {
            let mut sessions = active_sessions.write().await;
            if let Some(session) = sessions.get_mut(&session_id) {
                crate::agent::workflow::start::reset_session_execution_state(session).await;
            }
        }
        // A new workflow execution begins here (#3131): bump the session's
        // execution id so dispatch carried from the previous execution is
        // rejected, and record the id on the session so this execution's tool
        // batches carry it to `call_tool_with_execution`.
        crate::agent::workflow::start::begin_workflow_execution(
            active_sessions,
            proxy_manager,
            &session_id,
        )
        .await;

        // Update status to Queued immediately. `apply_session_status`
        // overwrites and then clears the transition claim from #3276 G1.1,
        // so the guard disarms once this succeeds; if it fails before that,
        // the guard's drop releases the claim so the session does not stay
        // stuck as "transitioning" (#3276 G2.1).
        crate::agent::lifecycle::update_session_status_with_dispatcher(
            session_repo,
            active_sessions,
            dispatcher,
            &session_id,
            crate::repositories::SessionStatus::Queued,
        )
        .await?;
        claim_guard.disarm();

        // Emit workflow started event
        let event = crate::agent::events::AgentEvent::WorkflowStarted {
            session_id: session_id.clone(),
        };
        if let Err(e) = dispatcher.emit_agent_event(event) {
            log::error!(
                "Failed to emit WorkflowStarted event during injection: {}",
                e
            );
        }

        Ok(MessageInjectionOutcome::started())
    } else {
        Ok(MessageInjectionOutcome::deferred(
            deferred_reason.expect("deferral reason set when not triggering"),
        ))
    }
}

/// #3276 G1.1/G2.1: releases the "transitioning to Queued" claim set before
/// the UserPromptSubmit hook. The claim must clear on **every** way out — a
/// hook `block`, a persistence or status failure, and a dropped caller
/// future (a Session API request is dropped on client disconnect while the
/// hook runs, which can take seconds). The explicit success path clears the
/// claim through `apply_session_status`; the guard covers the rest: when it
/// drops while still armed it schedules the clear on a spawned task, so a
/// cancelled injection can never leave the session stuck as "transitioning"
/// and defer every later injection until restart.
///
/// The scheduled clear cannot erase a newer claim: while the guard is armed
/// no other injection can claim the session (they defer on the claim), so
/// the clear always runs before any new claim can be set.
struct InjectionClaimGuard {
    active_sessions: Arc<
        tokio::sync::RwLock<std::collections::HashMap<String, crate::agent::state::AgentSession>>,
    >,
    session_id: String,
    armed: bool,
}

impl InjectionClaimGuard {
    /// Stop the guard once the claim has cleared on a controlled path, so a
    /// later drop does not clear a claim a newer injection may have set.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for InjectionClaimGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // Fast path: clear synchronously while the locks are free, so an
        // error return leaves no window in which the next injection still
        // sees the stale claim.
        if let Ok(mut sessions) = self.active_sessions.try_write() {
            if let Some(session) = sessions.get_mut(&self.session_id) {
                if let Ok(mut transition) = session.status_transition.try_write() {
                    *transition = None;
                    return;
                }
            }
        }
        // Slow path: a lock is contended. Drop is synchronous, so the clear
        // runs on a spawned task. While this guard is armed no other
        // injection can claim the session (they defer on the claim), so the
        // scheduled clear cannot erase a newer claim. Without a runtime
        // context (`Handle::try_current` fails, e.g. at shutdown) there is
        // nothing to spawn on; the in-memory claim dies with the process.
        let Some(handle) = tokio::runtime::Handle::try_current().ok() else {
            return;
        };
        let active_sessions = Arc::clone(&self.active_sessions);
        let session_id = self.session_id.clone();
        drop(handle.spawn(async move {
            let mut sessions = active_sessions.write().await;
            if let Some(session) = sessions.get_mut(&session_id) {
                *session.status_transition.write().await = None;
            }
        }));
    }
}

pub async fn inject_messages(
    manager: &AgentSessionManager,
    session_id: String,
    messages: Vec<Message>,
) -> Result<MessageInjectionOutcome, String> {
    inject_messages_with_tier(
        manager,
        session_id,
        messages,
        crate::models::pending::PendingTier::Idle,
    )
    .await
}

/// [`inject_messages`] with an explicit waiting tier for messages deferred
/// into a busy session's pending queue (#3859): `PendingTier::Immediate`
/// (Tier 2) is claimed at the start of the next LLM turn ahead of Tier 1.
pub async fn inject_messages_with_tier(
    manager: &AgentSessionManager,
    session_id: String,
    messages: Vec<Message>,
    tier: crate::models::pending::PendingTier,
) -> Result<MessageInjectionOutcome, String> {
    let dispatcher = manager.event_dispatcher();
    let outcome = inject_messages_with_dispatcher_and_tier(
        &manager.session_repo,
        &manager.active_sessions,
        &manager.proxy_manager,
        dispatcher.as_ref(),
        session_id.clone(),
        messages,
        tier,
    )
    .await?;

    if outcome.workflow_started {
        let session_repo = Arc::clone(&manager.session_repo);
        let active_sessions = Arc::clone(&manager.active_sessions);
        let proxy_manager = Arc::clone(&manager.proxy_manager);
        let events = manager.event_dispatcher();
        let session_id_clone = session_id.clone();

        tokio::spawn(async move {
            // Per-provider LLM request permits are acquired inside the
            // rust_executor immediately before each HTTP call (#3482).

            // Verify not cancelled/changed before promoting to Busy.
            {
                let active = active_sessions.read().await;
                if let Some(session) = active.get(&session_id_clone) {
                    if session.cancellation_token.is_cancelled()
                        || session.metadata.status != SessionStatus::Queued
                    {
                        log::info!(
                            "Session {} cancelled or status changed while queued. Aborting background injection.",
                            session_id_clone
                        );
                        return;
                    }
                } else {
                    log::warn!(
                        "Session {} not found in active sessions during background injection. Aborting.",
                        session_id_clone
                    );
                    return;
                }
            }

            // Transition status to Busy.
            let promoted = crate::agent::lifecycle::promote_queued_session_to_busy_with_dispatcher(
                &session_repo,
                &active_sessions,
                events.as_ref(),
                &session_id_clone,
            )
            .await;
            if let Ok(false) = promoted {
                log::info!(
                    "Session {} left Queued before its injected workflow started. Not starting it.",
                    session_id_clone
                );
                return;
            }
            if let Err(e) = promoted {
                log::error!(
                    "Failed to transition injected session {} to Busy: {}",
                    session_id_clone,
                    e
                );
                let error_event = crate::agent::events::AgentEvent::WorkflowError {
                    session_id: session_id_clone.clone(),
                    error: crate::agent::llm::types::AgentRuntimeError::new(
                        crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                        e.to_string(),
                    )
                    .with_code("BACKGROUND_INJECTION_FAILED"),
                };
                let _ = events.emit_agent_event(error_event);
                return;
            }

            // Ensure proxy is ready
            let proxy_ready_timeout = proxy_manager.startup_timeout_secs().await;
            if let Err(e) = crate::agent::workflow::start::ensure_proxy_ready(
                &proxy_manager,
                &events,
                &session_id_clone,
                proxy_ready_timeout,
            )
            .await
            {
                log::error!(
                    "Proxy check failed during background injection for session {}: {}",
                    session_id_clone,
                    e
                );
                let error = crate::agent::llm::types::AgentRuntimeError::new(
                    crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                    e.to_string(),
                )
                .with_code("BACKGROUND_INJECTION_FAILED");
                let _ = crate::agent::workflow::finish::finalize_session_error(
                    &session_repo,
                    &active_sessions,
                    events.as_ref(),
                    &session_id_clone,
                    error,
                )
                .await;
                return;
            }

            // Trigger LLM to pick up where it left off. Tier2Only (#3804).
            if let Err(e) = crate::agent::llm::request_llm_completion_with_recovery(
                &session_repo,
                &active_sessions,
                &proxy_manager,
                events.as_ref(),
                session_id_clone.clone(),
                crate::agent::state::ClaimScope::Tier2Only,
            )
            .await
            {
                log::error!(
                    "LLM completion failed in background injection for session {}: {:?}",
                    session_id_clone,
                    e
                );
                let error = crate::agent::llm::types::AgentRuntimeError::new(
                    crate::agent::llm::types::AgentRuntimeErrorType::AiServiceError,
                    e.to_string(),
                )
                .with_code("BACKGROUND_INJECTION_FAILED");
                let _ = crate::agent::workflow::finish::finalize_session_error(
                    &session_repo,
                    &active_sessions,
                    events.as_ref(),
                    &session_id_clone,
                    error,
                )
                .await;
            }
        });
    }

    Ok(outcome)
}

impl AgentSessionManager {
    /// Inject messages into the session. See [`MessageInjectionOutcome`] for
    /// whether a workflow started and which guard deferred it otherwise.
    pub async fn inject_messages(
        &self,
        session_id: String,
        messages: Vec<Message>,
    ) -> Result<MessageInjectionOutcome, String> {
        self.ensure_session_active(&session_id).await?;
        inject_messages(self, session_id, messages).await
    }

    /// Inject messages with an explicit waiting tier for the busy-session
    /// pending queue (#3859). See [`inject_messages_with_tier`].
    pub async fn inject_messages_with_tier(
        &self,
        session_id: String,
        messages: Vec<Message>,
        tier: crate::models::pending::PendingTier,
    ) -> Result<MessageInjectionOutcome, String> {
        self.ensure_session_active(&session_id).await?;
        inject_messages_with_tier(self, session_id, messages, tier).await
    }

    /// Append messages into session history without triggering a workflow or touching pending_queue
    pub async fn append_messages(
        &self,
        session_id: &str,
        messages: Vec<Message>,
    ) -> Result<(), String> {
        self.ensure_session_active(session_id).await?;
        crate::services::MessageService::append_messages_without_workflow(
            &self.active_sessions,
            self.events.as_ref(),
            session_id,
            messages,
        )
        .await
    }

    pub async fn get_pending_queue(
        &self,
        session_id: &str,
    ) -> Result<Vec<crate::models::pending::PendingQueueItem>, String> {
        self.ensure_session_active(session_id).await?;
        crate::agent::pending_queue::list_pending_messages(&self.active_sessions, session_id).await
    }

    pub async fn cancel_pending_prompt(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<bool, String> {
        self.ensure_session_active(session_id).await?;
        crate::agent::pending_queue::cancel_pending_message(
            &self.active_sessions,
            self.events.as_ref(),
            session_id,
            message_id,
        )
        .await
    }

    /// Promote or demote a waiting prompt between tiers (#3804).
    ///
    /// Updates the in-memory manager and the durable index, then re-emits
    /// `PendingQueueUpdated` so every listener sees the new claim order.
    /// Returns `false` when the prompt was already claimed or cancelled.
    pub async fn set_pending_prompt_tier(
        &self,
        session_id: &str,
        message_id: &str,
        tier: crate::models::pending::PendingTier,
    ) -> Result<bool, String> {
        self.ensure_session_active(session_id).await?;
        let owned = {
            let sessions = self.active_sessions.read().await;
            let Some(session) = sessions.get(session_id) else {
                return Err(format!("Session not found: {session_id}"));
            };
            let owned_result = session
                .pending_events
                .write()
                .await
                .set_tier(message_id, tier);
            owned_result
        };
        if !owned {
            return Ok(false);
        }

        match crate::state::get_pending_queue_repository()
            .update_tier(message_id, tier)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                // Index row vanished between the memory write and this update —
                // a concurrent claim/cancel owns the prompt now; nothing to fix.
                log::warn!(
                    "Tier update for pending prompt {} (session {}) found no index row; it was claimed or cancelled concurrently",
                    message_id,
                    session_id
                );
            }
            Err(error) => {
                // Roll the in-memory change back so UI and index cannot diverge.
                let previous = if tier == crate::models::pending::PendingTier::Immediate {
                    crate::models::pending::PendingTier::Idle
                } else {
                    crate::models::pending::PendingTier::Immediate
                };
                let sessions = self.active_sessions.read().await;
                if let Some(session) = sessions.get(session_id) {
                    session
                        .pending_events
                        .write()
                        .await
                        .set_tier(message_id, previous);
                }
                return Err(format!("Failed to persist pending prompt tier: {error}"));
            }
        }

        log::info!(
            "Pending prompt {} for session {} re-tiered to {:?} (#3804)",
            message_id,
            session_id,
            tier
        );
        crate::agent::pending_queue::emit_pending_queue_updated(
            &self.active_sessions,
            self.events.as_ref(),
            session_id,
        )
        .await?;
        Ok(true)
    }

    /// Remove a message from the in-memory cache.
    /// Used when messages are deleted via messages_delete command to keep cache in sync.
    pub async fn remove_message_from_cache(
        &self,
        session_id: &str,
        message_id: &str,
    ) -> Result<(), String> {
        let sessions = self.active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            let mut messages = session.messages.write().await;
            messages.retain(|m| m.id != message_id);
            log::debug!(
                "Removed message {} from in-memory cache for session {}. Remaining: {}",
                message_id,
                session_id,
                messages.len()
            );
            Ok(())
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    fn decide(
        status: SessionStatus,
        is_running: bool,
        stale_busy_repair_allowed: bool,
    ) -> Option<MessageInjectionDeferral> {
        injection_start_decision(&status, is_running, false, false, stale_busy_repair_allowed)
    }

    #[test]
    fn running_busy_defers() {
        assert_eq!(
            decide(SessionStatus::Busy, true, true),
            Some(MessageInjectionDeferral::Busy),
            "a Busy session with a running workflow always defers"
        );
    }

    #[test]
    fn stale_busy_repair_starts_without_another_backend() {
        assert_eq!(
            decide(SessionStatus::Busy, false, true),
            None,
            "Busy with no running workflow and no other live backend is a crash marker: repair and start"
        );
    }

    #[test]
    fn stale_busy_defers_when_another_backend_is_live() {
        // #3210 G1.1: the other-backend case. That Busy may be the other
        // backend's running workflow (is_running is per process), so this
        // process must not repair or start on it — same rule as startup
        // recovery skipping (#2855).
        assert_eq!(
            decide(SessionStatus::Busy, false, false),
            Some(MessageInjectionDeferral::Busy),
            "with another live backend the stale-Busy repair is not allowed"
        );
    }

    #[test]
    fn other_guards_keep_their_order() {
        assert_eq!(
            decide(SessionStatus::Queued, false, true),
            Some(MessageInjectionDeferral::Queued)
        );
        assert_eq!(
            injection_start_decision(&SessionStatus::Idle, false, true, false, true),
            Some(MessageInjectionDeferral::StatusTransition)
        );
        assert_eq!(
            injection_start_decision(&SessionStatus::Idle, false, false, true, true),
            Some(MessageInjectionDeferral::CompactionInFlight)
        );
        assert_eq!(decide(SessionStatus::Idle, false, true), None);
    }
}
