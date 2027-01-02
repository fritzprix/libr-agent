//! Session-level orchestration for the shared user prompt (#2543).
//!
//! One place admits the prompt, emits the request event, waits under the shared
//! timeout, and clears the slot. Callers (the shell password flow today, #2544
//! and #2547 next) get the outcome and never touch the slot directly.
//!
//! Only the waiting side emits [`AgentEvent::UserPromptResolved`]. Answer and
//! cancel messages travel through the same oneshot channel as an answer, so one
//! outcome produces exactly one resolved event no matter who resolved it.

use super::AgentSessionManager;
use crate::agent::events::AgentEvent;
use crate::agent::state::{
    admit_user_prompt, pending_user_prompt_summary, take_pending_user_prompt, wait_for_user_prompt,
    PendingUserPromptSummary, UserPromptAnswer, UserPromptOutcome, UserPromptPayload,
    WaitingToolCallRecord,
};

/// Per-session slot lookup shared by the query commands.
async fn prompt_slot(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Result<crate::agent::state::UserPromptSlot, String> {
    let active = manager.active_sessions().read().await;
    let session = active
        .get(session_id)
        .ok_or_else(|| format!("Session not found: {}", session_id))?;
    Ok(session.pending_user_prompt.clone())
}

/// The prompt currently waiting for a session, if any (requirement 7).
///
/// Returns `None` for an unknown session: a caller asking for a closed session
/// has no pending prompt, and that is not an error.
pub async fn pending_user_prompt_in(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Option<PendingUserPromptSummary> {
    let active = manager.active_sessions().read().await;
    let session = active.get(session_id)?;
    pending_user_prompt_summary(&session.pending_user_prompt).await
}

impl AgentSessionManager {
    /// Ask the local user for a `secret` or `question` and wait for the answer.
    ///
    /// Refused when another prompt already waits for this session (requirement
    /// 2). The slot is always cleared before returning, so a timeout never
    /// blocks the next request (requirements 5 and 9).
    pub async fn request_user_prompt(
        &self,
        session_id: &str,
        payload: UserPromptPayload,
    ) -> Result<UserPromptOutcome, String> {
        let slot = prompt_slot(self, session_id).await?;

        // No host means nobody can answer: fail now rather than after 300 s.
        // Both hosts (desktop app, headless runner) register the channel
        // dispatch agent, so its slot is the "is a UI host running" check (#3346).
        if crate::state::try_get_channel_dispatch_agent().is_none() {
            return Err("User prompt requires the desktop UI runtime".to_string());
        }

        let (request_id, receiver) = admit_user_prompt(&slot, payload.clone()).await?;
        let settings = crate::state::try_get_settings_repository()
            .map(|repo| repo as &dyn crate::repositories::SettingsRepository);
        let waiting_record = WaitingToolCallRecord::open(settings, session_id).await;

        if let Err(error) = self
            .events
            .emit_agent_event(AgentEvent::UserPromptRequested {
                session_id: session_id.to_string(),
                request_id: request_id.clone(),
                payload,
            })
        {
            // Nobody saw the dialog, so nobody can answer it.
            let _ = take_pending_user_prompt(&slot, &request_id).await;
            waiting_record.close().await;
            return Err(format!("Failed to open the user prompt: {}", error));
        }

        log::info!(
            "Waiting for user prompt on session {} (request_id={})",
            session_id,
            request_id
        );

        // Waiting for a human answer holds no provider capacity (#3538): release
        // the slot first, so a session blocked on `askUser` / a secret prompt
        // never starves other sessions of the same provider. The next LLM call
        // re-acquires it lazily.
        crate::agent::concurrency::release_session_provider_permit_for_wait(
            self.active_sessions(),
            session_id,
        )
        .await;

        let outcome = wait_for_user_prompt(&slot, &request_id, receiver).await;
        waiting_record.close().await;

        log::info!(
            "User prompt resolved on session {} (request_id={}, outcome={})",
            session_id,
            request_id,
            outcome.as_event_str()
        );

        // Single emitter for every outcome, including Stop and timeout.
        let _ = self
            .events
            .emit_agent_event(AgentEvent::UserPromptResolved {
                session_id: session_id.to_string(),
                request_id,
                outcome: outcome.as_event_str().to_string(),
            });

        Ok(outcome)
    }

    /// Deliver an answer to the waiting prompt (requirement 4).
    ///
    /// A `secret` answer reaches the waiting caller only; it is never written to
    /// the message history, an event, or a log.
    pub async fn answer_user_prompt(
        &self,
        session_id: &str,
        request_id: &str,
        answer: UserPromptAnswer,
    ) -> Result<bool, String> {
        let slot = prompt_slot(self, session_id).await?;

        let prompt = take_pending_user_prompt(&slot, request_id)
            .await
            .ok_or_else(|| crate::agent::state::USER_PROMPT_GONE_MESSAGE.to_string())?;

        log::info!(
            "Delivering answer for prompt on session {} (request_id={}, kind={:?})",
            session_id,
            request_id,
            prompt.payload.kind()
        );

        // False means the caller already gave up (timeout or Stop): nothing saved.
        Ok(prompt.answer(answer))
    }

    /// Cancel a waiting prompt without answering it (requirement 4).
    pub async fn cancel_user_prompt(
        &self,
        session_id: &str,
        request_id: &str,
    ) -> Result<bool, String> {
        self.answer_user_prompt(session_id, request_id, UserPromptAnswer::Cancelled)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::concurrency::ConcurrencyGate;
    use crate::agent::events::{AgentEvent, AgentEventDispatcher};
    use crate::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
    use crate::agent::repositories::AgentRepositories;
    use crate::agent::state::build_test_session;
    use crate::mcp::service_proxy_manager::MCPServiceProxyManager;
    use crate::repositories::{SessionRepository, SessionStatus, SqliteSessionRepository};
    use crate::session::SessionManager;
    use sea_orm::{ConnectOptions, Database};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    struct NoopDispatcher;

    impl AgentEventDispatcher for NoopDispatcher {
        fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
            Ok(())
        }
        fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
            Ok(())
        }
        fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
            Ok(())
        }
    }

    /// The user-prompt wait blocks on a human: the seam must release the
    /// session's provider slot before waiting, so another session on the same
    /// provider can run LLM work while this one waits (#3538 G1.3).
    #[tokio::test]
    async fn request_user_prompt_releases_the_session_provider_slot() {
        // Serialize with the other tests that bind the set-once
        // CHANNEL_DISPATCH_AGENT: this test writes it (init below) and reads
        // it (host check inside request_user_prompt), while the ui test's
        // force_set_channel_dispatch_agent replaces the same slot unsafely
        // (#3884 G1.1).
        let _lock = crate::state::lock_test_global_state().await;
        let db = Database::connect(ConnectOptions::new("sqlite::memory:".to_string()))
            .await
            .expect("in-memory database");
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(db.clone()));
        let proxy_manager = Arc::new(MCPServiceProxyManager::new(
            Arc::new(db),
            Arc::new(SessionManager::new().expect("session manager")),
        ));

        let sessions: Arc<RwLock<HashMap<String, crate::agent::state::AgentSession>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let manager = AgentSessionManager::new_with_repositories(
            Arc::new(NoopDispatcher),
            proxy_manager,
            AgentRepositories::new(session_repo),
            sessions.clone(),
        );
        // The host check (#3346) only requires a registered dispatch agent;
        // set-once, so a previous registration also satisfies it.
        crate::state::init_channel_dispatch_agent(manager.clone());

        let mut session = build_test_session("s-prompt");
        session.metadata.status = SessionStatus::Busy;
        let gate = ConcurrencyGate::new(2, 4);
        session.provider_llm_permit = Some(gate.acquire_llm_request("p1").await.expect("slot"));
        sessions
            .write()
            .await
            .insert("s-prompt".to_string(), session);

        let payload = UserPromptPayload::Secret {
            variable_name: "API_TOKEN".to_string(),
            label: "API token".to_string(),
            reuse_note: None,
        };
        let waiting = manager.request_user_prompt("s-prompt", payload);
        let driver = async {
            for _ in 0..300 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                if let Some(summary) = pending_user_prompt_in(&manager, "s-prompt").await {
                    let _ = manager
                        .answer_user_prompt(
                            "s-prompt",
                            &summary.request_id,
                            UserPromptAnswer::Secret("value".to_string()),
                        )
                        .await;
                    return;
                }
            }
            panic!("the user prompt never appeared");
        };
        let (outcome, ()) = tokio::join!(waiting, driver);

        assert!(
            outcome.is_ok(),
            "the answered prompt must succeed: {outcome:?}"
        );
        let holder = sessions.read().await;
        assert!(
            holder
                .get("s-prompt")
                .expect("session")
                .provider_llm_permit
                .is_none(),
            "request_user_prompt must release the provider slot before waiting (#3538)"
        );
    }
}
