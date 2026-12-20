//! The `tool__selectTools` entry point and the approval preview.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::mcp::builtin::service_id::{
    BuiltinServiceEntry, BUILTIN_SERVICE_REGISTRY, CORE_BUILTIN_SERVICE_ALIASES,
};
use crate::mcp::builtin::utils::load_session_tool_access;
use crate::mcp::types::MCPResult;
use crate::repositories::session_repository::SessionRepository;
use crate::state::get_session_repository;

use super::apply::{apply_or_reset_session_tool_override, merge_override, ApplyOutcome};
use super::selection::{
    invalid, known_servers, validate_selection, ARG_BUILTIN_SERVICES, ARG_MCP_SERVER_IDS,
};

/// Tool name as the approval policy sees it (`server__tool`).
pub const TOOL_NAME: &str = "tool__selectTools";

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
    use serde_json::json;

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
