//! Argument parsing and validation for a `tool__selectTools` request.

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::builtin::service_id::{BuiltinServiceId, BUILTIN_SERVICE_REGISTRY};
use crate::mcp::types::MCPResult;
use crate::repositories::mcp_server_repository::MCPServerRepository;
use crate::state::try_get_mcp_server_repository;

pub(super) const ARG_BUILTIN_SERVICES: &str = "builtinServices";
pub(super) const ARG_MCP_SERVER_IDS: &str = "mcpServerIds";

const ARG_RESET: &str = "reset";

pub(super) fn invalid(message: impl Into<String>) -> MCPResult {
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
pub(super) struct KnownServer {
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
pub(super) async fn known_servers() -> Result<Vec<KnownServer>, String> {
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
pub(super) struct Selection {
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
pub(super) fn validate_selection(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::MCPContent;
    use serde_json::json;

    use super::super::test_support::selection;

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
}
