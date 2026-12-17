use crate::mcp::builtin::tool_description::tool_description;
use crate::mcp::types::MCPTool;
use crate::mcp::utils::schema_builder::*;
use serde_json::json;

fn oauth_config_schema(description: Option<&str>) -> crate::mcp::schema::JSONSchema {
    object_prop(
        vec![
            (
                "type".to_string(),
                string_const_prop("oauth2.1", Some("Authentication type (always 'oauth2.1')")),
            ),
            (
                "discoveryUrl".to_string(),
                string_prop(
                    None,
                    None,
                    Some("RFC 8414 OAuth 2.0 Authorization Server Metadata discovery endpoint."),
                ),
            ),
            (
                "authorizationEndpoint".to_string(),
                string_prop(None, None, Some("Authorization endpoint URL.")),
            ),
            (
                "tokenEndpoint".to_string(),
                string_prop(None, None, Some("Token endpoint URL.")),
            ),
            (
                "registrationEndpoint".to_string(),
                string_prop(None, None, Some("Client registration endpoint URL.")),
            ),
            (
                "clientId".to_string(),
                string_prop(None, None, Some("OAuth client ID.")),
            ),
            (
                "redirectUri".to_string(),
                string_prop(None, None, Some("OAuth redirect URI.")),
            ),
            (
                "scopes".to_string(),
                array_schema(
                    string_prop(None, None, None),
                    Some("List of OAuth scopes to request."),
                ),
            ),
            (
                "usePkce".to_string(),
                boolean_prop(Some("Whether to use PKCE. Default is true.")),
            ),
            (
                "resourceParameter".to_string(),
                string_prop(
                    None,
                    None,
                    Some("Resource parameter for target audience/endpoint."),
                ),
            ),
        ],
        vec!["type".to_string()],
        description,
    )
}

fn stdio_transport_schema() -> crate::mcp::schema::JSONSchema {
    object_prop(
        vec![
            (
                "type".to_string(),
                string_const_prop("stdio", Some("Transport type (always 'stdio')")),
            ),
            (
                "command".to_string(),
                string_prop(
                    Some(1),
                    None,
                    Some("Executable to launch (e.g., 'npx', 'uvx', 'node'). Required."),
                ),
            ),
            (
                "args".to_string(),
                array_schema(
                    string_prop(None, None, None),
                    Some("Arguments for the executable."),
                ),
            ),
            (
                "env".to_string(),
                object_map_prop(Some(
                    "Environment variables for the process. Write a secret as {{secret:NAME}}; the user enters it in a secure prompt.",
                )),
            ),
        ],
        vec!["type".to_string(), "command".to_string()],
        Some("stdio transport: launch a local process."),
    )
}

fn http_transport_schema() -> crate::mcp::schema::JSONSchema {
    object_prop(
        vec![
            (
                "type".to_string(),
                enum_prop_required(vec!["http", "http-sse"], "Transport type"),
            ),
            (
                "url".to_string(),
                string_prop(
                    Some(1),
                    None,
                    Some("Server URL. Required. A secret query value may be {{secret:NAME}}."),
                ),
            ),
            (
                "protocolVersion".to_string(),
                string_prop(
                    None,
                    None,
                    Some(
                        "HTTP protocol version. If omitted, default: 2025-06-18.",
                    ),
                ),
            ),
            (
                "sessionId".to_string(),
                string_prop(
                    None,
                    None,
                    Some(
                        "Existing HTTP session ID to resume. If omitted, start a fresh HTTP session.",
                    ),
                ),
            ),
            (
                "headers".to_string(),
                object_map_prop(Some(
                    "HTTP headers for HTTP transport. Write a secret as {{secret:NAME}}, e.g. \"Bearer {{secret:GITHUB_PAT}}\".",
                )),
            ),
            (
                "enableSSE".to_string(),
                boolean_prop(Some(
                    "If true, use SSE for streaming HTTP transport. If omitted/false (default), use standard HTTP transport behavior.",
                )),
            ),
        ],
        vec!["type".to_string(), "url".to_string()],
        Some("HTTP transport: connect to a remote server URL."),
    )
}

fn transport_config_schema(description: Option<&str>) -> crate::mcp::schema::JSONSchema {
    one_of_object_schema(
        vec![stdio_transport_schema(), http_transport_schema()],
        description,
    )
}

/// Register a new MCP server configuration
pub fn register_server_tool() -> MCPTool {
    let transport_schema = transport_config_schema(Some("Transport configuration"));
    let oauth_schema = oauth_config_schema(Some("Optional OAuth 2.1 authentication configuration"));

    MCPTool {
        name: "registerServer".to_string(),
        title: Some("Register Server".to_string()),
        description: tool_description(
            "Save an external MCP server configuration and return its server ID for assistant attachment.",
            &["Have transport details ready (stdio command or HTTP URL)."],
            &[
                "Choose a unique slug name (e.g., 'github', 'local-fs').",
                "Provide a short description of when agents should use this server.",
                "Configure transport (stdio, http, or http-sse) with required fields.",
            ],
            &[
                "Verify connectivity with tool__verifyServer (connectivity only — not session enablement).",
                "Attach the server ID to an agent template via agent__updateAgent for future sessions; start a new session to use it.",
                "Use tool__selectTools({\"mcpServerIds\":[\"<id>\"]}) to enable it in the session you are in now.",
                "Confirm callable tools with tool__listServers({\"availability\":\"session\"}).",
            ],
        ),
        input_schema: object_prop(
            vec![
                (
                    "name".to_string(),
                    string_prop_with_examples(
                        Some(1),
                        Some(63),
                        Some("Unique human-readable slug for management (e.g., 'github', 'local-fs')."),
                        vec![json!("github"), json!("local-fs")],
                    ),
                ),
                (
                    "description".to_string(),
                    string_prop_required("Short purpose statement describing when this server should be used."),
                ),
                ("transport".to_string(), transport_schema),
                ("authentication".to_string(), oauth_schema),
            ],
            vec!["name".to_string(), "description".to_string(), "transport".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Update configuration for an existing MCP server
pub fn update_server_tool() -> MCPTool {
    let transport_schema = transport_config_schema(Some(
        "Replacement transport configuration. Set type to stdio (command, args, env) or http/http-sse (url, headers, enableSSE). Supply the full transport object for the target type.",
    ));
    let oauth_schema =
        oauth_config_schema(Some("Replacement OAuth 2.1 authentication configuration"));

    MCPTool {
        name: "updateServer".to_string(),
        title: Some("Update Server".to_string()),
        description: tool_description(
            "Update a saved external MCP server configuration and re-verify it.",
            &["Know the server slug from tool__listServers."],
            &[
                "Provide the server name (slug) to update.",
                "Pass transport with the correct type and required fields for that transport.",
                "Optionally change description; omit fields you want to leave unchanged.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                (
                    "name".to_string(),
                    string_prop_required("Target server name (slug) to update"),
                ),
                ("transport".to_string(), transport_schema),
                ("authentication".to_string(), oauth_schema),
                (
                    "description".to_string(),
                    string_prop(
                        None,
                        None,
                        Some(
                            "Optional new description. If omitted, keep the existing description unchanged.",
                        ),
                    ),
                ),
                (
                    "reenterSecrets".to_string(),
                    array_schema(
                        string_prop(None, None, None),
                        Some("Names of {{secret:NAME}} templates the user must enter again, for example after a wrong key. If omitted, a stored value is reused when the URL scheme, host, and port (or command and args) are unchanged."),
                    ),
                ),
            ],
            vec!["name".to_string(), "transport".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Delete an MCP server configuration
pub fn delete_server_tool() -> MCPTool {
    MCPTool {
        name: "deleteServer".to_string(),
        title: Some("Delete Server".to_string()),
        description: tool_description(
            "Permanently delete a saved external MCP server configuration.",
            &["Confirm no active agents depend on this server (check agent__listAgents)."],
            &[
                "Identify the server slug from tool__listServers.",
                "Remove the configuration — this cannot be undone.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![(
                "name".to_string(),
                string_prop_required("Name of the server to delete"),
            )],
            vec!["name".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Verify server connectivity and configuration
pub fn verify_server_tool() -> MCPTool {
    MCPTool {
        name: "verifyServer".to_string(),
        title: Some("Verify Server".to_string()),
        description: tool_description(
            "Verify a saved external MCP server can connect and refresh its cached tool metadata. This does not enable tools in the currently active session — use tool__selectTools for that.",
            &["Server must already be registered via tool__registerServer."],
            &[
                "Pass the server slug name.",
                "Wait for connectivity check and tool cache refresh.",
            ],
            &["To use a verified server in the session you are in now, call tool__selectTools."],
        ),
        input_schema: object_prop(
            vec![(
                "name".to_string(),
                string_prop_required("Server name to verify"),
            )],
            vec!["name".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Find tools across all sources in one call (unified discovery)
pub fn list_tools_tool() -> MCPTool {
    MCPTool {
        name: "listServers".to_string(),
        title: Some("List Servers".to_string()),
        description: tool_description(
            "Browse builtin tools and saved external MCP servers. Add query to filter results.",
            &[],
            &[
                "Choose scope (all, internal, external) and availability (inventory vs session).",
                "For a capability request without a package or URL, use scope=catalog first to find a curated preset.",
                "Use query to filter by tool name, description, or server name.",
                "Leave forceVerify=false (default) for fast cached external metadata; set true only when you need live re-verification.",
            ],
            &[
                "Register missing servers with tool__registerServer.",
                "Attach external server IDs to agent templates via agent__updateAgent for future sessions only; use tool__selectTools to change the tools of the session you are in.",
            ],
        ),
        input_schema: object_prop(
            vec![
                (
                    "query".to_string(),
                    string_prop(
                        None,
                        None,
                        Some(
                            "Filter over tool names, descriptions, and server names. If omitted, return unfiltered results.",
                        ),
                    ),
                ),
                (
                    "scope".to_string(),
                    enum_prop(
                        vec!["all", "internal", "external", "catalog"],
                        "all",
                        Some(
                            "Result scope: all, builtin only, external only, or catalog (curated MCP presets with registerServer-ready transport and required inputs; already registered presets are marked). If omitted, default: all.",
                        ),
                    ),
                ),
                (
                    "availability".to_string(),
                    enum_prop(
                        vec!["inventory", "session"],
                        "inventory",
                        Some(
                            "inventory = list all registered servers and builtin tools. session = show only tools that are currently permitted in this active session.",
                        ),
                    ),
                ),
                (
                    "forceVerify".to_string(),
                    boolean_prop(Some(
                        "If true, live-verify each external server and refresh cached tool metadata (slower). If false or omitted (default), use metadata from the last tool__verifyServer run.",
                    )),
                ),
                (
                    "limit".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(100),
                        50,
                        Some("Maximum number of results to return (pagination). Default: 50."),
                    ),
                ),
                (
                    "offset".to_string(),
                    integer_prop_with_default(
                        Some(0),
                        None,
                        0,
                        Some("Number of results to skip (pagination). Default: 0."),
                    ),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Returns all MCP Manager tools
pub fn all_tools() -> Vec<MCPTool> {
    vec![
        list_tools_tool(),
        register_server_tool(),
        update_server_tool(),
        delete_server_tool(),
        verify_server_tool(),
        select_tools_tool(),
    ]
}
/// Narrow this session's tool selection (#3519)
pub fn select_tools_tool() -> MCPTool {
    MCPTool {
        name: "selectTools".to_string(),
        title: Some("Select Tools".to_string()),
        description: tool_description(
            "Choose which built-in services and connected MCP servers this session may use. The choice is saved for this session only and applies from the next message; other sessions and the assistant default stay untouched.",
            &["Runs inside a session. Needs approval before it takes effect."],
            &[
                "Send only the fields you want to change; omitted fields keep their current value.",
                "Pass an empty array to turn a whole group off.",
                "Core services (workspace, agent, ui, tool, ...) stay on even when left out.",
                "Use tool__listServers with scope=all to see what can be selected.",
            ],
            &[
                "Send `reset: true` alone to go back to the assistant default.",
                "A headless run cannot wait for approval, so selectTools refuses there.",
            ],
        ),
        input_schema: object_prop(
            vec![
                (
                    "builtinServices".to_string(),
                    array_schema(
                        string_prop_required("Canonical built-in service name, e.g. \"browser\""),
                        Some("Built-in service groups this session may use. Replaces the current list; an empty array turns them all off."),
                    ),
                ),
                (
                    "mcpServerIds".to_string(),
                    array_schema(
                        string_prop_required("MCP server id or name as shown by tool__listServers"),
                        Some("Connected MCP servers this session may use. Replaces the current list; an empty array turns them all off."),
                    ),
                ),
                (
                    "reset".to_string(),
                    boolean_prop_with_default(
                        false,
                        Some("Clear the selection and fall back to the assistant default. Cannot be combined with the other fields."),
                    ),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}
