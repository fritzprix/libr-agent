use super::AgentSessionManager;
use crate::repositories::planning_repository::PlanningRepository;

/// `/clear`: return quickly with Idle + empty history/pending queue.
///
/// Observed failure mode (session x9b7rtc… 08:12):
/// 1. Clear awaited browser dispose (often 5s+ timeout) BEFORE wiping
///    messages / emitting ResourceUpdated.
/// 2. FE kept showing history and `agent_execute_command` stayed pending,
///    so the user issued another `/clear` (nested clear).
/// 3. Meanwhile a new inject could reach Busy; the late clear then wiped
///    expected_response without re-settling Idle → zombie Busy → later
///    submits sat in pending forever.
///
/// Fix: settle transcript/status first, emit clear, return; browser
/// teardown is best-effort and must not gate the command.
pub(crate) async fn reset_session(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Result<(), String> {
    async fn settle_idle(
        manager: &AgentSessionManager,
        session_id: &str,
        is_active: bool,
    ) -> Result<(), String> {
        if is_active {
            crate::agent::lifecycle::update_session_status_with_dispatcher(
                &manager.session_repo,
                &manager.active_sessions,
                manager.events.as_ref(),
                session_id,
                crate::repositories::SessionStatus::Idle,
            )
            .await
        } else {
            manager
                .session_repo
                .update_status(session_id, crate::repositories::SessionStatus::Idle, None)
                .await
                .map_err(|e| format!("Failed to update session status in DB: {}", e))
        }
    }

    // 0. Cancel workflow if running
    {
        let sessions = manager.active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            session.cancellation_token.cancel();
        }
    }

    // 0b. Transition to Idle early (release active permit / UI feedback)
    let is_active = {
        let sessions = manager.active_sessions.read().await;
        sessions.contains_key(session_id)
    };
    settle_idle(manager, session_id, is_active).await?;

    // 1. Delete messages from DB
    let message_repo = manager
        .message_repo()
        .ok_or_else(|| "Message repository not initialized; cannot reset session".to_string())?;
    message_repo
        .delete_by_session(session_id)
        .await
        .map_err(|e| format!("Failed to delete messages from DB: {}", e))?;

    // 2. Clear planning data (goal, todo, scratchpad)
    let planning_repo = crate::state::try_get_planning_repository()
        .ok_or_else(|| "Planning repository not initialized; cannot reset session".to_string())?;
    planning_repo
        .clear_session(session_id)
        .await
        .map_err(|e| format!("Failed to clear planning data during reset: {}", e))?;

    // 3. Delete compact context
    if let Some(compact_repo) = manager.compact_context_repo() {
        if let Err(e) = compact_repo.delete_by_session_id(session_id).await {
            log::warn!("Failed to clear compact context during reset: {}", e);
        }
    } else {
        log::warn!("Compact context repository not initialized; skipping compact context clear during reset");
    }

    // 3b. Clear the persisted context-gauge numbers: a cleared session must not
    // restore the previous history's usage on reopen (#3526). Best-effort like
    // the compact context above.
    if let Err(e) = manager
        .session_repo
        .set_last_preflight_token_metrics(session_id, None)
        .await
    {
        log::warn!(
            "Failed to clear preflight token metrics during reset for {}: {}",
            session_id,
            e
        );
    }

    // 4. Clear in-memory active session cache
    {
        let mut sessions = manager.active_sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.clear().await;
        }
    }

    // 5. Drop durable + in-memory pending waiters (clear is a hard reset)
    if let Err(e) = crate::agent::pending_queue::discard_all_pending_messages(
        &manager.active_sessions,
        Some(manager.events.as_ref()),
        session_id,
    )
    .await
    {
        log::warn!(
            "Failed to discard pending messages during reset for {}: {}",
            session_id,
            e
        );
    }

    // 6. Re-cancel + force Idle again — closes mid-clear Busy race window
    {
        let sessions = manager.active_sessions.read().await;
        if let Some(session) = sessions.get(session_id) {
            session.cancellation_token.cancel();
        }
    }
    let is_active = {
        let sessions = manager.active_sessions.read().await;
        sessions.contains_key(session_id)
    };
    settle_idle(manager, session_id, is_active).await?;

    // 7. Notify frontend that history is gone (drives UI clear)
    crate::agent::events::emit_resource_updated("session", "clear", Some(session_id.to_string()));

    // 8. Browser dispose can hang for seconds — never block `/clear` on it
    let browser_session_id = session_id.to_string();
    tokio::spawn(async move {
        if let Some(browser_svc) = crate::state::try_get_interactive_browser_server() {
            if let Err(e) = browser_svc
                .close_agent_browser_sessions(&browser_session_id)
                .await
            {
                log::warn!("Failed to close browser session during reset: {}", e);
            }
        }
    });

    // SessionEnd hook (#3005): `/clear` ends the conversation, which is the
    // `clear` reason Claude Code sends for the same command. The matching
    // `SessionStart` with `source=clear` follows right below. The event's
    // 1.5 s default budget keeps this off the `/clear` critical path.
    {
        let mut params = crate::services::hooks::HookEnvelopeParams::new(
            session_id,
            std::path::PathBuf::from("."),
            crate::services::hooks::HookEvent::SessionEnd,
        );
        let reason = crate::services::hooks::SessionEndReason::Clear;
        params.session_end_reason = Some(reason);
        let _ = crate::services::hooks::dispatch_hook_event(
            crate::services::hooks::HookEvent::SessionEnd,
            reason.as_str(),
            &params,
            session_id,
        )
        .await;
    }

    crate::services::hooks::spawn_session_start(
        session_id,
        crate::services::hooks::SessionStartSource::Clear,
    );

    Ok(())
}

impl AgentSessionManager {
    pub async fn reset_session(&self, session_id: &str) -> Result<(), String> {
        reset_session(self, session_id).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::events::{AgentEventDispatcher, PreflightTokenMetrics};
    use crate::agent::lifecycle::creation::test_support::{
        init_isolated_test_env, RecordingEventDispatcher,
    };
    use crate::agent::repositories::AgentRepositories;
    use crate::agent::state::build_test_session;
    use crate::repositories::{
        SessionRepository, SqliteMessageRepository, SqlitePendingQueueRepository,
        SqliteSessionRepository,
    };
    use std::collections::HashMap;
    use std::sync::Arc;

    /// #3526: `/clear` drops the stored context-gauge numbers with the rest of
    /// the history, so a reopened cleared session never shows stale usage.
    #[tokio::test]
    async fn reset_session_clears_stored_preflight_token_metrics() {
        let _lock = crate::state::lock_test_global_state().await;
        let session_id = "reset-preflight-metrics".to_string();
        let env = init_isolated_test_env().await;
        let db = env.db.as_ref().clone();
        let session_repo = Arc::new(SqliteSessionRepository::new(db.clone()));
        crate::state::set_message_repository(SqliteMessageRepository::new(db.clone()));
        crate::state::set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        crate::state::set_session_repository(SqliteSessionRepository::new(db.clone()));

        let active_session = build_test_session(&session_id);
        let metadata = active_session.metadata.clone();
        let mut active_map = HashMap::new();
        active_map.insert(session_id.clone(), active_session);

        let manager = AgentSessionManager::new_with_repositories(
            Arc::new(RecordingEventDispatcher::default()) as Arc<dyn AgentEventDispatcher>,
            Arc::clone(&env.proxy_manager),
            AgentRepositories::new(Arc::clone(&session_repo) as Arc<dyn SessionRepository>),
            Arc::new(tokio::sync::RwLock::new(active_map)),
        );

        let metrics = PreflightTokenMetrics {
            conservative_prompt_tokens: 10_000,
            prompt_anchored_total_tokens: 12_000,
            safe_input_token_limit: 100_000,
            measured_output_tokens_reserve: 4_000,
            effective_input_budget: 96_000,
            total_budget_tokens: 14_000,
            system_prompt_tokens: 3_000,
            tools_tokens: 1_500,
            selected_message_count: 12,
            compact_summary_injected: false,
            preserved_calibration_ratio: None,
        };
        session_repo
            .upsert_session(&metadata)
            .await
            .expect("insert the session row");
        session_repo
            .set_last_preflight_token_metrics(&session_id, Some(&metrics))
            .await
            .expect("store metrics");
        assert!(session_repo
            .get_last_preflight_token_metrics(&session_id)
            .await
            .expect("load")
            .is_some());

        manager.reset_session(&session_id).await.expect("reset");

        assert!(
            session_repo
                .get_last_preflight_token_metrics(&session_id)
                .await
                .expect("load")
                .is_none(),
            "/clear must drop the stored context usage"
        );
    }
}
