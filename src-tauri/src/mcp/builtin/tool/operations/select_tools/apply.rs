//! Merging a validated selection into the stored session tool override,
//! persisting it, and rebuilding the caches that serve the tool list.

use std::collections::BTreeSet;

use crate::agent::events::emit_resource_updated;
use crate::mcp::builtin::utils::load_session_tool_access;
use crate::repositories::session_repository::{SessionRepository, SessionToolOverride};
use crate::services::skill_service::invalidate_skill_scan_cache;
use crate::state::{
    get_mcp_service_proxy_manager, get_session_repository, try_get_active_sessions,
    try_get_event_dispatcher,
};

use super::selection::Selection;

/// Merge a validated selection into the stored override.
///
/// Omitted fields keep their current value; `reset` clears the whole override.
pub(super) fn merge_override(
    current: Option<&SessionToolOverride>,
    selection: &Selection,
) -> Option<SessionToolOverride> {
    if selection.reset {
        return None;
    }
    let mut builtin_services = current.and_then(|o| o.builtin_services.clone());
    let mut mcp_server_ids = current.and_then(|o| o.mcp_server_ids.clone());
    if let Some(services) = &selection.builtin_services {
        builtin_services = Some(services.clone());
    }
    if let Some(servers) = &selection.mcp_server_ids {
        mcp_server_ids = Some(servers.clone());
    }
    Some(SessionToolOverride {
        builtin_services,
        mcp_server_ids,
    })
}

/// Result of applying a session tool override (#3519).
pub(crate) struct ApplyOutcome {
    /// True when the bounded external readiness wait expired, so some newly
    /// enabled servers may still be connecting when the next request goes out.
    pub external_servers_still_connecting: bool,
}

/// Upper bound for the external readiness wait inside `tool__selectTools`.
/// The settings-driven discovery timeout can be minutes; a tool call that
/// blocks that long reads as a hang.
const EXTERNAL_READY_WAIT_CAP_SECS: u64 = 60;

/// The external MCP servers this session can actually use right now.
///
/// Derived from the resolved agent configuration, so it already accounts for the
/// assistant default — unlike the raw override fields, which are `None` both for
/// "no override" and for "override with an empty list" (G1.2).
async fn effective_external_servers(session_id: &str) -> BTreeSet<String> {
    load_session_tool_access(Some(session_id))
        .await
        .allowed_external_server_ids
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// Persist a session tool override (`None` clears it) and make the running
/// session pick it up.
///
/// Shared with the user-facing Reset command (#3522): both entry points have to
/// invalidate the same caches, so the invalidation lives here and nowhere else.
pub(crate) async fn apply_or_reset_session_tool_override(
    session_id: &str,
    override_config: Option<SessionToolOverride>,
) -> Result<ApplyOutcome, String> {
    // Snapshot before the write: `reset: true` and a first-time override both
    // leave the stored override shapes looking alike while the assistant's
    // external servers change, so only the effective set tells the truth (G1.2).
    let external_before = effective_external_servers(session_id).await;

    // The session row is the source of truth every later resolve reads from.
    get_session_repository()
        .update_session_tool_override(session_id, override_config.as_ref())
        .await
        .map_err(|e| format!("Failed to save the tool selection: {}", e))?;

    // A running turn resolves its tool config from the in-memory session
    // metadata, not from the database — mirror the write so the next request in
    // this same session sees the new selection, and drop the cached prompt that
    // still lists the old tools.
    if let Some(sessions) = try_get_active_sessions() {
        let mut sessions = sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.metadata.tool_config_override = override_config.clone();
            *session.cached_stable_prompt.write().await = None;
        }
    }

    invalidate_skill_scan_cache();
    emit_resource_updated("session", "update", Some(session_id.to_string()));

    // The proxy is the live tool list, and recreating it re-reads the new
    // configuration. Destroying first would drop the tools of a running session
    // and break builtin-only manager reuse (#3521). A failed rebuild is reported
    // rather than swallowed: the selection is saved, but this session's tools did
    // not change (G1.3).
    let manager = get_mcp_service_proxy_manager();
    manager
        .ensure_configured_proxy(session_id, try_get_event_dispatcher())
        .await
        .map_err(|e| {
            format!(
                "Saved the tool selection, but rebuilding this session's tools failed: {}",
                e
            )
        })?;

    // External discovery keeps running in the background after the proxy is
    // rebuilt and the next LLM request does not wait for it, so a server enabled
    // by this call would be missing from the very next turn. Wait — bounded.
    let external_servers_changed = effective_external_servers(session_id).await != external_before;
    let mut external_servers_still_connecting = false;
    if external_servers_changed {
        let wait_secs = manager
            .startup_timeout_secs()
            .await
            .min(EXTERNAL_READY_WAIT_CAP_SECS);
        external_servers_still_connecting = manager
            .wait_until_proxy_ready(session_id, wait_secs)
            .await
            .is_err();
    }

    Ok(ApplyOutcome {
        external_servers_still_connecting,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    use super::super::test_support::selection;

    #[test]
    fn omitted_fields_survive_a_merge() {
        let current = SessionToolOverride {
            builtin_services: Some(vec!["workspace".to_string()]),
            mcp_server_ids: Some(vec!["srv-1".to_string()]),
        };
        let parsed = selection(json!({ "builtinServices": ["tool"] })).unwrap();
        let merged = merge_override(Some(&current), &parsed).unwrap();
        assert_eq!(merged.builtin_services, Some(vec!["tool".to_string()]));
        assert_eq!(merged.mcp_server_ids, Some(vec!["srv-1".to_string()]));
    }

    #[test]
    fn reset_clears_the_whole_override() {
        let current = SessionToolOverride {
            builtin_services: Some(vec!["workspace".to_string()]),
            mcp_server_ids: Some(vec!["srv-1".to_string()]),
        };
        let parsed = selection(json!({ "reset": true })).unwrap();
        assert!(parsed.reset);
        assert_eq!(merge_override(Some(&current), &parsed), None);
    }

    #[test]
    fn a_merge_without_a_current_override_keeps_only_what_was_sent() {
        let parsed = selection(json!({ "mcpServerIds": ["srv-1"] })).unwrap();
        let merged = merge_override(None, &parsed).unwrap();
        assert_eq!(merged.builtin_services, None);
        assert_eq!(merged.mcp_server_ids, Some(vec!["srv-1".to_string()]));
    }

    /// Stand up the global state a real `tool__selectTools` call needs: an
    /// in-memory database with an assistant-backed session, and a proxy manager
    /// so `ensure_configured_proxy` runs for real instead of being stubbed (G1.5).
    async fn init_select_tools_session() -> String {
        let env = crate::agent::lifecycle::creation::test_support::init_isolated_test_env().await;
        let db = env.db.as_ref().clone();
        crate::state::set_database_connection(db.clone());
        crate::state::set_session_repository(
            crate::repositories::session_repository::SqliteSessionRepository::new(db),
        );
        crate::state::set_mcp_service_proxy_manager(env.proxy_manager.clone());

        use crate::repositories::assistant_repository::AssistantRepository;
        crate::state::get_assistant_repository()
            .create_assistant(
                "assistant-select-tools".to_string(),
                "Select tools".to_string(),
                serde_json::json!({
                    "systemPrompt": "base",
                    "allowedBuiltInServiceAliases": ["planning"]
                })
                .to_string(),
            )
            .await
            .expect("assistant row");

        let mut session =
            crate::repositories::session_repository::SessionMetadata::test_fixture("select-tools");
        session.assistant_id = Some("assistant-select-tools".to_string());
        let session_id = session.id.clone();
        crate::state::get_session_repository()
            .upsert_session(&session)
            .await
            .expect("session row");
        session_id
    }

    async fn stored_override(session_id: &str) -> Option<SessionToolOverride> {
        crate::state::get_session_repository()
            .get_session(session_id)
            .await
            .expect("read session")
            .and_then(|session| session.tool_config_override)
    }

    /// #3519 G1.5: drive the real apply path — the session row, the resolved
    /// access the next turn reads, and the reset back to the assistant default.
    #[tokio::test]
    async fn applying_a_selection_persists_it_and_reset_restores_the_assistant() {
        let _guard = crate::state::lock_test_global_state().await;
        let session_id = init_select_tools_session().await;

        assert!(
            stored_override(&session_id).await.is_none(),
            "a fresh session starts without an override"
        );

        let parsed = selection(json!({ "builtinServices": ["browser"] })).unwrap();
        let outcome = apply_or_reset_session_tool_override(
            &session_id,
            Some(merge_override(None, &parsed).unwrap()),
        )
        .await
        .expect("apply");
        assert!(
            !outcome.external_servers_still_connecting,
            "no external server is involved"
        );

        let persisted = stored_override(&session_id).await.expect("override row");
        assert_eq!(
            persisted.builtin_services,
            Some(vec!["browser".to_string()])
        );

        let aliases = load_session_tool_access(Some(&session_id))
            .await
            .allowed_builtin_aliases
            .expect("builtin list");
        assert!(aliases.contains(&"browser".to_string()), "{aliases:?}");
        assert!(
            !aliases.contains(&"planning".to_string()),
            "the assistant default is replaced, not merged: {aliases:?}"
        );

        apply_or_reset_session_tool_override(&session_id, None)
            .await
            .expect("reset");
        assert!(
            stored_override(&session_id).await.is_none(),
            "reset clears the row"
        );
        let aliases = load_session_tool_access(Some(&session_id))
            .await
            .allowed_builtin_aliases
            .expect("builtin list");
        assert!(
            aliases.contains(&"planning".to_string()),
            "reset returns to the assistant default: {aliases:?}"
        );
        assert!(!aliases.contains(&"browser".to_string()), "{aliases:?}");
    }
}
