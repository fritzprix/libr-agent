//! `tool__selectTools` — per-session narrowing of the tool allowlists (#3519).
//!
//! The persisted session override is the single source of truth: every consumer
//! (`load_session_tool_access`, `ensure_configured_proxy`,
//! `apply_session_tool_override`) reads it back from the session row. This
//! module validates a request, merges it field by field into the stored
//! override, persists it, and invalidates the caches that would otherwise keep
//! serving the previous tool list.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::agent::events::emit_resource_updated;
use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::builtin::service_id::{
    BuiltinServiceEntry, BuiltinServiceId, BUILTIN_SERVICE_REGISTRY, CORE_BUILTIN_SERVICE_ALIASES,
};
use crate::mcp::builtin::utils::load_session_tool_access;
use crate::mcp::types::MCPResult;
use crate::repositories::mcp_server_repository::MCPServerRepository;
use crate::repositories::session_repository::{SessionRepository, SessionToolOverride};
use crate::services::skill_service::invalidate_skill_scan_cache;
use crate::state::{
    get_mcp_service_proxy_manager, get_session_repository, try_get_active_sessions,
    try_get_event_dispatcher, try_get_mcp_server_repository,
};

/// Tool name as the approval policy sees it (`server__tool`).
pub const TOOL_NAME: &str = "tool__selectTools";

const ARG_RESET: &str = "reset";
const ARG_BUILTIN_SERVICES: &str = "builtinServices";
const ARG_MCP_SERVER_IDS: &str = "mcpServerIds";

fn invalid(message: impl Into<String>) -> MCPResult {
    guided_error(ErrorCategory::InvalidInput, message, ToolGroup::Tool).to_mcp_result()
}

/// Resolve a user-supplied service name to its canonical alias.
///
/// Canonical names match case-insensitively; anything else goes through the
/// shared alias table so `dataset` resolves to `history`.
fn canonical_builtin_alias(requested: &str) -> Option<String> {
    let needle = requested.trim();
    if needle.is_empty() {
        return None;
    }
    if let Some(entry) = BUILTIN_SERVICE_REGISTRY
        .iter()
        .find(|entry| entry.canonical.eq_ignore_ascii_case(needle))
    {
        return Some(entry.canonical.to_string());
    }
    BuiltinServiceId::from_alias(needle).map(|id| id.to_string())
}

fn valid_service_list() -> String {
    let mut names: Vec<&str> = BUILTIN_SERVICE_REGISTRY
        .iter()
        .map(|entry| entry.canonical)
        .collect();
    names.sort_unstable();
    names.join(", ")
}

fn valid_server_list(servers: &[KnownServer]) -> String {
    if servers.is_empty() {
        return "none registered yet — use `tool__registerServer` first".to_string();
    }
    let mut names: Vec<String> = servers
        .iter()
        .map(|server| format!("{} ({})", server.name, server.id))
        .collect();
    names.sort();
    names.join(", ")
}

/// A registered MCP server, reduced to what a selection needs.
pub(crate) struct KnownServer {
    pub id: String,
    pub name: String,
    /// Cached tool count from the last verification, when known.
    pub tool_count: Option<i32>,
}

/// Every registered MCP server.
///
/// Reports a missing registry as an error rather than panicking: the approval
/// preview already treats a failed lookup as "no names to resolve", and a tool
/// call should return a readable error instead of taking the process down.
async fn known_servers() -> Result<Vec<KnownServer>, String> {
    let repo = try_get_mcp_server_repository()
        .ok_or_else(|| "MCP server registry is not available".to_string())?;
    let servers = repo
        .list()
        .await
        .map_err(|e| format!("Failed to list MCP servers: {}", e))?;
    Ok(servers
        .into_iter()
        .map(|server| KnownServer {
            id: server.id,
            name: server.name,
            tool_count: server.tool_count,
        })
        .collect())
}

/// A validated, de-duplicated request. `None` means "leave this field alone".
#[derive(Debug)]
pub(crate) struct Selection {
    pub builtin_services: Option<Vec<String>>,
    pub mcp_server_ids: Option<Vec<String>>,
    pub reset: bool,
}

fn parse_string_array(args: &Value, key: &str) -> Result<Option<Vec<String>>, MCPResult> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| invalid(format!("`{}` must be an array of strings.", key)))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        Some(_) => Err(invalid(format!("`{}` must be an array of strings.", key))),
    }
}

/// Validate a raw `tool__selectTools` argument object.
pub(crate) fn validate_selection(
    args: &Value,
    servers: &[KnownServer],
) -> Result<Selection, MCPResult> {
    let known = [ARG_RESET, ARG_BUILTIN_SERVICES, ARG_MCP_SERVER_IDS];
    if let Some(object) = args.as_object() {
        for key in object.keys() {
            if !known.contains(&key.as_str()) {
                return Err(invalid(format!(
                    "Unknown argument `{}`. Supported arguments: `{}`, `{}`, `{}`.",
                    key, ARG_RESET, ARG_BUILTIN_SERVICES, ARG_MCP_SERVER_IDS
                )));
            }
        }
    }

    let reset = match args.get(ARG_RESET) {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(invalid("`reset` must be true or false.")),
    };

    let requested_services = parse_string_array(args, ARG_BUILTIN_SERVICES)?;
    let requested_servers = parse_string_array(args, ARG_MCP_SERVER_IDS)?;

    if reset && (requested_services.is_some() || requested_servers.is_some()) {
        return Err(invalid(
            "`reset` cannot be combined with `builtinServices` or `mcpServerIds` — send one or the other.",
        ));
    }
    if !reset && requested_services.is_none() && requested_servers.is_none() {
        return Err(invalid(format!(
            "Nothing to do: pass `{}` and/or `{}`, or `{}`: true to clear the selection.",
            ARG_BUILTIN_SERVICES, ARG_MCP_SERVER_IDS, ARG_RESET
        )));
    }

    let builtin_services = match requested_services {
        None => None,
        Some(names) => {
            let mut canonical: Vec<String> = Vec::new();
            for name in &names {
                match canonical_builtin_alias(name) {
                    Some(alias) if !canonical.contains(&alias) => canonical.push(alias),
                    Some(_) => {}
                    None => {
                        return Err(invalid(format!(
                            "Unknown builtin service `{}`. Valid services: {}.",
                            name,
                            valid_service_list()
                        )))
                    }
                }
            }
            Some(canonical)
        }
    };

    let mcp_server_ids = match requested_servers {
        None => None,
        Some(ids) => {
            let mut resolved: Vec<String> = Vec::new();
            for id in &ids {
                let needle = id.trim();
                let server = servers.iter().find(|server| {
                    server.id.eq_ignore_ascii_case(needle)
                        || server.name.eq_ignore_ascii_case(needle)
                });
                match server {
                    Some(server) if !resolved.contains(&server.id) => {
                        resolved.push(server.id.clone())
                    }
                    Some(_) => {}
                    None => {
                        return Err(invalid(format!(
                            "Unknown MCP server `{}`. Registered servers: {}.",
                            id,
                            valid_server_list(servers)
                        )))
                    }
                }
            }
            Some(resolved)
        }
    };

    Ok(Selection {
        builtin_services,
        mcp_server_ids,
        reset,
    })
}

/// Merge a validated selection into the stored override.
///
/// Omitted fields keep their current value; `reset` clears the whole override.
pub(crate) fn merge_override(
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

/// Readable one-line summary of a pending `tool__selectTools` approval (#3519).
///
/// Server ids are resolved to the names the user chose in Settings, so the
/// approval card reads as a decision instead of a blob of identifiers. Core
/// services are called out because narrowing the optional ones never removes
/// them — a user who is not told that may approve for the wrong reason (G1.4).
pub(crate) async fn approval_preview(args: &Value) -> String {
    let servers = known_servers().await.unwrap_or_default();
    let name_of = |id: &str| {
        servers
            .iter()
            .find(|server| server.id == id)
            .map(|server| server.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let core_note = || {
        format!(
            "The {} core services (workspace, agent, ui, tool, ...) stay on either way.",
            CORE_BUILTIN_SERVICE_ALIASES.len()
        )
    };

    if args.get("reset").and_then(Value::as_bool) == Some(true) {
        return format!(
            "Clear this session's tool selection and go back to the assistant default. {}",
            core_note()
        );
    }

    let mut parts: Vec<String> = Vec::new();
    if let Some(services) = args.get(ARG_BUILTIN_SERVICES).and_then(Value::as_array) {
        let names: Vec<&str> = services.iter().filter_map(Value::as_str).collect();
        parts.push(if names.is_empty() {
            "turn off every optional built-in service".to_string()
        } else {
            format!(
                "keep only these optional built-in services: {}",
                names.join(", ")
            )
        });
    }
    if let Some(ids) = args.get(ARG_MCP_SERVER_IDS).and_then(Value::as_array) {
        let names: Vec<String> = ids.iter().filter_map(Value::as_str).map(name_of).collect();
        parts.push(if names.is_empty() {
            "turn off every connected tool".to_string()
        } else {
            format!("keep only these connected tools: {}", names.join(", "))
        });
    }
    if parts.is_empty() {
        return args.to_string();
    }
    format!(
        "Select only {} for this session. {}",
        parts.join(" and "),
        core_note()
    )
}

/// `tool__selectTools` — narrow this session's tool selection.
pub async fn select_tools(args: Value, session_id: Option<&str>) -> Result<MCPResult, String> {
    let Some(session_id) = session_id else {
        return Ok(invalid(
            "No session context: `tool__selectTools` narrows one session, so it must run inside a session.",
        ));
    };

    let servers = known_servers().await?;
    let selection = match validate_selection(&args, &servers) {
        Ok(selection) => selection,
        Err(result) => return Ok(result),
    };

    let repo = get_session_repository();
    let current = repo
        .get_session(session_id)
        .await
        .map_err(|e| format!("Failed to load session {}: {}", session_id, e))?
        .and_then(|session| session.tool_config_override);

    let merged = merge_override(current.as_ref(), &selection);
    let already_in_effect = match (&current, &merged) {
        (Some(a), Some(b)) => a == b,
        (None, None) => true,
        _ => false,
    };

    let outcome = if already_in_effect {
        ApplyOutcome {
            external_servers_still_connecting: false,
        }
    } else {
        apply_or_reset_session_tool_override(session_id, merged.clone()).await?
    };

    // Report what the session can actually use now, not what was requested:
    // core services stay on no matter what the selection says.
    let access = load_session_tool_access(Some(session_id)).await;
    let allowed_services: BTreeSet<String> = access
        .allowed_builtin_aliases
        .unwrap_or_default()
        .into_iter()
        .collect();
    let canonical_of = |entry: &BuiltinServiceEntry| entry.canonical.to_string();

    let core_services: Vec<String> = BUILTIN_SERVICE_REGISTRY
        .iter()
        .filter(|entry| !entry.optional)
        .map(canonical_of)
        .collect();
    let optional_enabled: Vec<String> = BUILTIN_SERVICE_REGISTRY
        .iter()
        .filter(|entry| entry.optional && allowed_services.contains(entry.canonical))
        .map(canonical_of)
        .collect();
    let optional_disabled: Vec<String> = BUILTIN_SERVICE_REGISTRY
        .iter()
        .filter(|entry| entry.optional && !allowed_services.contains(entry.canonical))
        .map(canonical_of)
        .collect();

    let allowed_server_ids: BTreeSet<String> = access
        .allowed_external_server_ids
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut mcp_servers: Vec<Value> = Vec::new();
    let mut external_tool_count = 0i64;
    for server in servers
        .iter()
        .filter(|s| allowed_server_ids.contains(&s.id))
    {
        if let Some(count) = server.tool_count {
            external_tool_count += i64::from(count);
        }
        mcp_servers.push(json!({
            "id": server.id,
            "name": server.name,
            "toolCount": server.tool_count,
        }));
    }
    mcp_servers.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .cmp(b["name"].as_str().unwrap_or(""))
    });

    let server_names: Vec<&str> = mcp_servers
        .iter()
        .filter_map(|server| server["name"].as_str())
        .collect();
    let headline = if selection.reset {
        "Selection cleared — this session is back to the assistant default."
    } else if already_in_effect {
        "Already in effect — nothing changed."
    } else {
        "Selection saved for this session."
    };
    let mut lines = vec![
        headline.to_string(),
        format!(
            "Always on: {}.",
            if core_services.is_empty() {
                "none".to_string()
            } else {
                core_services.join(", ")
            }
        ),
        format!(
            "Optional built-ins on: {}.",
            if optional_enabled.is_empty() {
                "none".to_string()
            } else {
                optional_enabled.join(", ")
            }
        ),
        format!(
            "Optional built-ins off: {}.",
            if optional_disabled.is_empty() {
                "none".to_string()
            } else {
                optional_disabled.join(", ")
            }
        ),
        format!(
            "Connected tools on: {} (about {} tools).",
            if server_names.is_empty() {
                "none".to_string()
            } else {
                server_names.join(", ")
            },
            external_tool_count
        ),
    ];
    if outcome.external_servers_still_connecting {
        lines.push(
            "Some connected tools were still starting up; they appear once their server finishes connecting.".to_string(),
        );
    }
    lines.push(
        "This applies from the next message. Other sessions and the assistant default are unchanged.".to_string(),
    );

    Ok(MCPResult::success_with_data(
        &lines.join("\n"),
        json!({
            "sessionId": session_id,
            "applied": !already_in_effect,
            "builtin": {
                "core": core_services,
                "optionalEnabled": optional_enabled,
                "optionalDisabled": optional_disabled,
            },
            "mcpServers": mcp_servers,
            "approximateExternalToolCount": external_tool_count,
            "externalServersStillConnecting": outcome.external_servers_still_connecting,
            "effectiveFrom": "nextRequest",
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::MCPContent;

    fn servers() -> Vec<KnownServer> {
        vec![
            KnownServer {
                id: "srv-1".to_string(),
                name: "GitHub".to_string(),
                tool_count: None,
            },
            KnownServer {
                id: "srv-2".to_string(),
                name: "Slack".to_string(),
                tool_count: None,
            },
        ]
    }

    fn selection(args: Value) -> Result<Selection, MCPResult> {
        validate_selection(&args, &servers())
    }

    fn text_of(result: MCPResult) -> String {
        match result.content.unwrap().into_iter().next() {
            Some(MCPContent::Text { text }) => text,
            other => panic!("expected text content, got {:?}", other),
        }
    }

    #[test]
    fn rejects_unknown_arguments_and_lists_the_supported_ones() {
        let text = text_of(selection(json!({ "builtinServerIds": [] })).unwrap_err());
        assert!(text.contains("Unknown argument"), "{}", text);
        assert!(text.contains("builtinServices"), "{}", text);
    }

    #[test]
    fn rejects_an_empty_call() {
        let text = text_of(selection(json!({})).unwrap_err());
        assert!(text.contains("Nothing to do"), "{}", text);
    }

    #[test]
    fn reset_is_mutually_exclusive_with_the_selection_fields() {
        let text =
            text_of(selection(json!({ "reset": true, "builtinServices": ["tool"] })).unwrap_err());
        assert!(text.contains("cannot be combined"), "{}", text);
    }

    #[test]
    fn unknown_service_is_rejected_with_the_valid_list() {
        let text = text_of(selection(json!({ "builtinServices": ["nonsense"] })).unwrap_err());
        assert!(text.contains("Unknown builtin service"), "{}", text);
        assert!(text.contains("workspace"), "{}", text);
    }

    #[test]
    fn unknown_server_is_rejected_with_the_registered_servers() {
        let text = text_of(selection(json!({ "mcpServerIds": ["nope"] })).unwrap_err());
        assert!(text.contains("Unknown MCP server"), "{}", text);
        assert!(text.contains("GitHub"), "{}", text);
    }

    #[test]
    fn services_are_canonicalised_and_de_duplicated() {
        let parsed =
            selection(json!({ "builtinServices": ["Tool", "tool", "WORKSPACE"] })).unwrap();
        assert_eq!(
            parsed.builtin_services,
            Some(vec!["tool".to_string(), "workspace".to_string()])
        );
    }

    #[test]
    fn servers_resolve_by_name_and_are_stored_as_ids() {
        let parsed = selection(json!({ "mcpServerIds": ["slack", "srv-1", "Slack"] })).unwrap();
        assert_eq!(
            parsed.mcp_server_ids,
            Some(vec!["srv-2".to_string(), "srv-1".to_string()])
        );
    }

    #[test]
    fn an_empty_array_is_a_valid_selection() {
        let parsed = selection(json!({ "builtinServices": [], "mcpServerIds": [] })).unwrap();
        assert_eq!(parsed.builtin_services, Some(vec![]));
        assert_eq!(parsed.mcp_server_ids, Some(vec![]));
    }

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

    /// #3519 G1.4: the approval card is the only place a user learns what a
    /// selection does, so it has to say the core services stay on either way.
    #[tokio::test]
    async fn the_approval_preview_says_which_services_stay_on() {
        let _guard = crate::state::lock_test_global_state().await;
        let _env = crate::agent::lifecycle::creation::test_support::init_isolated_test_env().await;

        let preview = approval_preview(&json!({ "builtinServices": ["browser"] })).await;
        assert!(preview.contains("optional built-in services"), "{preview}");
        assert!(preview.contains("core services"), "{preview}");
        assert!(
            !preview.contains("not a built-in service"),
            "the old wording implied a core service could be turned off: {preview}"
        );

        let reset = approval_preview(&json!({ "reset": true })).await;
        assert!(
            reset.contains("Clear this session's tool selection"),
            "{reset}"
        );
        assert!(reset.contains("core services"), "{reset}");
    }
}
