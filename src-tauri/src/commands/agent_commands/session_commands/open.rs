use super::super::contracts::{AgentOpenSessionResponse, PendingApprovalSnapshot};
use crate::agent::AgentSessionManager;
use crate::repositories::message_repository::MessageRepository;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionMetadata;
use crate::server::session_ownership;
use crate::state::get_session_repository;
use crate::utils::session_id::{
    resolve_session_id_among, should_try_legacy_session_resolve, SessionIdResolve,
};
use tauri::{command, State};

const DEFAULT_INITIAL_MESSAGE_LIMIT: u64 = 40;

/// Resolve a UI/route session reference to the stored session id.
///
/// Exact storage id first; legacy short suffix / `session-{…}` as read-only fallback.
pub(super) async fn resolve_tauri_session_ref(session_ref: &str) -> Result<String, String> {
    let repo = get_session_repository();
    if repo
        .get_session(session_ref)
        .await
        .map_err(|e| format!("Failed to look up session: {}", e))?
        .is_some()
    {
        return Ok(session_ref.to_string());
    }

    if !should_try_legacy_session_resolve(session_ref) {
        return Err(format!("Session not found: {}", session_ref));
    }

    let candidates = repo
        .get_all_session_ids()
        .await
        .map_err(|e| format!("Failed to list sessions: {}", e))?;
    let candidate_refs: Vec<&str> = candidates.iter().map(|id| id.as_str()).collect();

    match resolve_session_id_among(candidate_refs, session_ref) {
        SessionIdResolve::Unique(id) => Ok(id.to_string()),
        SessionIdResolve::Missing => Err(format!("Session not found: {}", session_ref)),
        SessionIdResolve::Ambiguous(count) => Err(format!(
            "Ambiguous session reference '{}': matches {} sessions. Use the full storage id.",
            session_ref, count
        )),
    }
}

/// Resume a session and return only the recent transcript slice needed for initial UI rendering.
#[command]
pub async fn agent_open_session(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
    initial_message_limit: Option<u64>,
) -> Result<AgentOpenSessionResponse, String> {
    let message_limit = initial_message_limit.unwrap_or(DEFAULT_INITIAL_MESSAGE_LIMIT);

    // Legacy short / session- prefixed routes → storage key. Resolve before
    // claiming so ownership is only ever keyed by the storage id.
    let session_id = resolve_tauri_session_ref(&session_id).await?;

    // Host path: opening claims the session for this process's run
    // (#2856); refused while another live process owns it.
    session_ownership::claim(&session_id).await?;

    // Warm reopen when the session is already active.
    if let Some(warm) = try_open_warm_session(&manager, &session_id, message_limit).await? {
        return Ok(warm);
    }

    let session_manager = crate::session::get_session_manager()?;
    crate::session::hydrate_persisted_workspace_override_from_global(session_manager, &session_id)
        .await?;

    let session = manager.resume_session(&session_id).await?;
    build_open_session_response(&manager, session, &session_id, message_limit).await
}

/// Fast path when the storage id is already in the active map and MCP proxy is ready.
async fn try_open_warm_session(
    manager: &AgentSessionManager,
    session_ref: &str,
    message_limit: u64,
) -> Result<Option<AgentOpenSessionResponse>, String> {
    let runtime_state = manager.get_runtime_state(session_ref).await;
    if !runtime_state.proxy.ready {
        return Ok(None);
    }

    // SessionMetadata is a plain Clone snapshot (owned strings/ints/enums).
    // Clone while the read lock is held so we never retain a map reference.
    let session = {
        let active = manager.active_sessions_arc();
        let sessions = active.read().await;
        let Some(active_session) = sessions.get(session_ref) else {
            return Ok(None);
        };
        active_session.metadata.clone()
    };

    log::debug!(
        "Opening warm session {} (skip resolve/hydrate/resume)",
        session_ref
    );
    Ok(Some(
        build_open_session_response(manager, session, session_ref, message_limit).await?,
    ))
}

async fn build_open_session_response(
    manager: &AgentSessionManager,
    mut session: SessionMetadata,
    session_id: &str,
    message_limit: u64,
) -> Result<AgentOpenSessionResponse, String> {
    // Open payloads must expose the live SSOT (active metadata, else DB), not a
    // stale caller-provided SessionMetadata clone taken before a concurrent mode change.
    session.execution_mode = manager.get_execution_mode(session_id).await;

    let repo = crate::state::get_message_repository();
    let mut message_slice = repo
        .get_recent_slice(session_id, message_limit)
        .await
        .map_err(|e| format!("Failed to load recent session messages: {}", e))?;
    // Pending prompts are stored in `messages` plus a `pending_queue` index.
    // Strip only true waiters (LayeredPendingQueue). Never strip:
    // - IDs already on the live active message stack (promoted / Idle path)
    // - Idle/Paused incomplete-turn tip (session-start request must stay on stack)
    let active = manager.active_sessions_arc();
    let (mut protect_ids, pending_approvals, pending_user_prompt) = {
        let sessions = active.read().await;
        if let Some(active_session) = sessions.get(session_id) {
            let protect_ids = {
                let messages = active_session.messages.read().await;
                messages.iter().map(|m| m.id.clone()).collect()
            };
            let approvals = active_session.pending_approvals.read().await;
            let pending_approvals = approvals
                .iter()
                .map(|(tool_call_id, data)| PendingApprovalSnapshot {
                    tool_call_id: tool_call_id.clone(),
                    tool_name: data.tool_name.clone(),
                    arguments: data.arguments.clone(),
                    approval_kind: data.approval_kind,
                    request_id: data.request_id.clone(),
                    description: data.description.clone(),
                    input_preview: data.input_preview.clone(),
                })
                .collect();
            drop(approvals);
            let pending_user_prompt = crate::agent::state::pending_user_prompt_summary(
                &active_session.pending_user_prompt,
            )
            .await;
            (protect_ids, pending_approvals, pending_user_prompt)
        } else {
            (std::collections::HashSet::new(), Vec::new(), None)
        }
    };

    if matches!(
        session.status,
        crate::repositories::SessionStatus::Idle | crate::repositories::SessionStatus::Paused
    ) {
        if let Some(tip_id) =
            crate::agent::pending_queue::incomplete_turn_user_id(&message_slice.items)
        {
            protect_ids.insert(tip_id.to_string());
        }
    }

    crate::agent::pending_queue::strip_pending_queue_messages_with_protect(
        session_id,
        &mut message_slice.items,
        &protect_ids,
    )
    .await?;
    let runtime_state = manager.get_runtime_state(session_id).await;
    // #3435: surface the live waiting-for-slot flag from this process's
    // in-memory session state. Display-only; the stored status stays busy.
    let waiting_for_slot = manager
        .active_sessions_arc()
        .read()
        .await
        .get(session_id)
        .map(|active_session| active_session.waiting_for_slot)
        .unwrap_or(false);

    // Reopened sessions rebuild the error guide from the stored summary
    // (#3399); a stored value that is not valid JSON reads as none. The
    // summary is auxiliary metadata: a failed read must not make the
    // session unopenable, so it logs and degrades to no summary.
    let last_error = match crate::state::get_session_repository()
        .get_last_error(session_id)
        .await
    {
        Ok(value) => value,
        Err(e) => {
            log::error!(
                "Session {}: could not load the last error summary: {}",
                session_id,
                e
            );
            None
        }
    };

    // The last context-gauge numbers survive a switch or restart (#3526).
    // Auxiliary metadata: a failed read logs and degrades to no metrics so the
    // session still opens.
    let preflight_token_metrics = match crate::state::get_session_repository()
        .get_last_preflight_token_metrics(session_id)
        .await
    {
        Ok(value) => value,
        Err(e) => {
            log::error!(
                "Session {}: could not load the last preflight token metrics: {}",
                session_id,
                e
            );
            None
        }
    };

    Ok(AgentOpenSessionResponse {
        session,
        messages: message_slice.into(),
        pending_approvals,
        pending_user_prompt,
        waiting_for_slot,
        runtime_state,
        last_error,
        preflight_token_metrics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::events::AgentEventDispatcher;
    use crate::agent::lifecycle::creation::test_support::{
        init_isolated_test_env, RecordingEventDispatcher,
    };
    use crate::agent::repositories::AgentRepositories;
    use crate::agent::state::build_test_session;
    use crate::repositories::{
        SqliteMessageRepository, SqlitePendingQueueRepository, SqliteSessionRepository,
    };
    use std::collections::HashMap;
    use std::sync::Arc;

    /// #3435: the open response surfaces the live waiting-for-slot flag from
    /// the in-memory session state, and clears when the guard clears it.
    #[tokio::test]
    async fn open_response_surfaces_waiting_for_slot() {
        let session_id = "open-waiting-slot".to_string();
        let env = init_isolated_test_env().await;
        let db = env.db.as_ref().clone();
        crate::state::set_message_repository(SqliteMessageRepository::new(db.clone()));
        crate::state::set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        crate::state::set_session_repository(SqliteSessionRepository::new(db.clone()));

        let mut active_session = build_test_session(&session_id);
        active_session.waiting_for_slot = true;
        let metadata = active_session.metadata.clone();
        let mut active_map = HashMap::new();
        active_map.insert(session_id.clone(), active_session);

        let manager = AgentSessionManager::new_with_repositories(
            Arc::new(RecordingEventDispatcher::default()) as Arc<dyn AgentEventDispatcher>,
            Arc::clone(&env.proxy_manager),
            AgentRepositories::new(Arc::new(SqliteSessionRepository::new(db))),
            Arc::new(tokio::sync::RwLock::new(active_map)),
        );

        let response = build_open_session_response(&manager, metadata.clone(), &session_id, 100)
            .await
            .expect("build open response");
        assert!(
            response.waiting_for_slot,
            "open response must surface the live waiting-for-slot flag"
        );

        manager
            .active_sessions_arc()
            .write()
            .await
            .get_mut(&session_id)
            .expect("session in active map")
            .waiting_for_slot = false;
        let response = build_open_session_response(&manager, metadata, &session_id, 100)
            .await
            .expect("build open response");
        assert!(
            !response.waiting_for_slot,
            "cleared flag must clear the open response"
        );
    }

    /// #3526: the open response restores the stored context-gauge numbers, so a
    /// reopened session paints the last usage instead of `—`.
    #[tokio::test]
    async fn open_response_restores_stored_preflight_token_metrics() {
        let _lock = crate::state::lock_test_global_state().await;
        let session_id = "open-preflight-metrics".to_string();
        let env = init_isolated_test_env().await;
        let db = env.db.as_ref().clone();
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
            AgentRepositories::new(Arc::new(SqliteSessionRepository::new(db))),
            Arc::new(tokio::sync::RwLock::new(active_map)),
        );

        // No stored metrics: the response says so instead of inventing numbers.
        let response = build_open_session_response(&manager, metadata.clone(), &session_id, 100)
            .await
            .expect("build open response");
        assert!(response.preflight_token_metrics.is_none());

        let metrics = crate::agent::events::PreflightTokenMetrics {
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
        let repo = crate::state::get_session_repository();
        repo.upsert_session(&metadata)
            .await
            .expect("insert the session row");
        repo.set_last_preflight_token_metrics(&session_id, Some(&metrics))
            .await
            .expect("store metrics");

        let response = build_open_session_response(&manager, metadata, &session_id, 100)
            .await
            .expect("build open response");
        assert_eq!(
            response.preflight_token_metrics,
            Some(metrics),
            "a reopened session must restore the stored context usage"
        );
    }
}
