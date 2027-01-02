use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ========================================
// V2 Type Definitions (MCP 2025-06-18 Spec)
// ========================================

/// Represents transport-specific configuration using discriminated union pattern.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum TransportConfig {
    /// Standard I/O transport for local MCP servers
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: HashMap<String, String>,
    },
    /// HTTP/HTTPS transport for remote MCP servers (Streamable HTTP)
    /// `http-sse` is accepted as an alias for backward compatibility with frontend-saved records
    #[serde(alias = "http-sse")]
    Http {
        url: String,
        #[serde(default = "default_protocol_version")]
        #[serde(rename = "protocolVersion", alias = "protocol_version")]
        protocol_version: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(rename = "sessionId", alias = "session_id")]
        session_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        headers: Option<HashMap<String, String>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(rename = "enableSSE", alias = "enable_sse")]
        enable_sse: Option<bool>,
        #[serde(skip_serializing_if = "Option::is_none")]
        security: Option<SecurityConfig>,
    },
}

fn default_protocol_version() -> String {
    "2025-06-18".to_string()
}

/// Security configuration for HTTP transport
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityConfig {
    #[serde(default)]
    pub enable_dns_rebinding_protection: bool,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
}

/// OAuth 2.1 authentication configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthConfig {
    #[serde(rename = "type", alias = "oauth_type", alias = "oauthType")]
    pub oauth_type: String, // Always "oauth2.1"
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "discoveryUrl", alias = "discovery_url")]
    pub discovery_url: Option<String>, // RFC 8414 discovery endpoint
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "authorizationEndpoint", alias = "authorization_endpoint")]
    pub authorization_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "tokenEndpoint", alias = "token_endpoint")]
    pub token_endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "registrationEndpoint", alias = "registration_endpoint")]
    pub registration_endpoint: Option<String>, // RFC 7591
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "clientId", alias = "client_id")]
    pub client_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "clientSecret", alias = "client_secret")]
    pub client_secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "redirectUri", alias = "redirect_uri")]
    pub redirect_uri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
    #[serde(default = "default_use_pkce")]
    #[serde(rename = "usePkce", alias = "use_pkce", alias = "usePKCE")]
    pub use_pkce: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "resourceParameter", alias = "resource_parameter")]
    pub resource_parameter: Option<String>, // RFC 9728
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "customParams", alias = "custom_params")]
    pub custom_params: Option<HashMap<String, String>>,
}

fn default_use_pkce() -> bool {
    true
}

/// Server metadata (vendor, version, etc.)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Where an agent-installed MCP server came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerProvenanceSource {
    /// Exact transport of a curated `mcp-server.json` preset (installed without approval).
    Catalog,
    /// Any other command or URL (installed through the hard-approval gate).
    External,
}

/// Install provenance stored with agent-registered servers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProvenance {
    pub source: ServerProvenanceSource,
    /// Catalog preset name when `source` is `catalog`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preset: Option<String>,
    /// Unix epoch milliseconds.
    pub recorded_at: i64,
}

/// MCP Server Configuration (MCP 2025-06-18 Spec Compliant)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPServerConfig {
    /// Server name - optional in JSON, will be populated from DB name column if missing
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub transport: TransportConfig,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication: Option<OAuthConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<ServerMetadata>,
    /// `None` for servers saved before provenance existed or from the settings UI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<ServerProvenance>,
}

/// Ownership marker for MCP servers installed by a plugin (#2924).
///
/// Stored as `pluginSource: "plugin:<source_id>"` inside the server's config
/// JSON, so no schema migration is needed and the marker survives raw-JSON
/// updates. Plugin-owned servers are read-only: update, delete, and import
/// paths reject them, and only the plugin's uninstall removes them.
pub const PLUGIN_SOURCE_KEY: &str = "pluginSource";

/// Marker prefix for `pluginSource` values (`plugin:<source_id>`).
pub const PLUGIN_SOURCE_PREFIX: &str = "plugin:";

/// Returns the `plugin:<source_id>` owner marker from a stored MCP server
/// config JSON, or `None` when the row is not plugin-owned.
pub fn plugin_source_of(config_json: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(config_json).ok()?;
    let owner = value.get(PLUGIN_SOURCE_KEY)?.as_str()?;
    (!owner.is_empty()).then(|| owner.to_string())
}

/// Represents metadata annotations for an `MCPTool`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPToolAnnotations {
    /// The intended audience for the tool's output (e.g., "user", "assistant").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audience: Option<Vec<String>>,
    /// A priority level for the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<f64>,
    /// An ISO 8601 timestamp of when the tool was last modified.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// A map for any other custom annotations.
    #[serde(flatten)]
    pub additional: serde_json::Map<String, serde_json::Value>,
}

/// Represents a tool that can be invoked via the Model-Context-Protocol.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPTool {
    /// The unique name of the tool.
    pub name: String,
    /// A human-readable title for the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// A detailed description of what the tool does.
    pub description: String,
    /// The JSON Schema for the tool's input parameters.
    #[serde(rename = "inputSchema")]
    pub input_schema: crate::mcp::schema::JSONSchema,
    /// The JSON Schema for the tool's output.
    #[serde(rename = "outputSchema", skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<crate::mcp::schema::JSONSchema>,
    /// Additional metadata about the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotations: Option<MCPToolAnnotations>,
    /// Declarative wait/poll contract for loop-recovery and PollTracker integration.
    #[serde(rename = "x-libragent-wait", skip_serializing_if = "Option::is_none")]
    pub libragent_wait: Option<crate::mcp::wait_extension::LibragentWaitExtension>,
}

/// Represents a JSON-RPC error object as defined by the MCP specification.
#[derive(Debug, Serialize, Deserialize)]
pub struct MCPError {
    /// A number that indicates the error type that occurred.
    pub code: i32,
    /// A string providing a short description of the error.
    pub message: String,
    /// A primitive or structured value that contains additional information about the error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Defines options for text generation (sampling).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplingOptions {
    /// The model to use for the generation.
    pub model: Option<String>,
    /// The maximum number of tokens to generate.
    pub max_tokens: Option<u32>,
    /// Sampling temperature. When unset, provider/serving-engine defaults apply.
    pub temperature: Option<f64>,
    /// The nucleus sampling probability.
    pub top_p: Option<f64>,
    /// The number of top tokens to consider for sampling.
    pub top_k: Option<u32>,
    /// A list of sequences to stop generation at.
    pub stop_sequences: Option<Vec<String>>,
    /// The presence penalty.
    pub presence_penalty: Option<f64>,
    /// The frequency penalty.
    pub frequency_penalty: Option<f64>,
}

/// Represents a request for text generation (sampling).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplingRequest {
    /// The prompt to use for generation.
    pub prompt: String,
    /// Optional parameters for the sampling request.
    pub options: Option<SamplingOptions>,
}

/// Represents service information for content origin tracking.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceInfo {
    pub server_name: String,
    pub tool_name: String,
    pub backend_type: String, // "ExternalMCP" | "BuiltInWeb" | "BuiltInRust"
}

/// Represents MCP content items (text or resource).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
#[serde(rename_all = "lowercase")]
pub enum MCPContent {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "audio")]
    Audio {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "video")]
    Video {
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    #[serde(rename = "resource")]
    Resource {
        resource: serde_json::Value,
        #[serde(rename = "serviceInfo")]
        service_info: ServiceInfo,
    },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(rename = "thinkingTime")]
        #[serde(skip_serializing_if = "Option::is_none")]
        thinking_time: Option<f64>,
    },
    #[serde(rename = "tool_call")]
    ToolCall {
        id: String,
        name: String,
        arguments: String,
    },
}

/// Represents the pure result of a tool execution (without JSON-RPC wrapper).
/// This is what built-in tools should return before being wrapped in MCPResponse.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MCPResult {
    /// Content items returned by the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<MCPContent>>,
    /// Structured data returned by the tool.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<serde_json::Value>,
    /// Flag indicating if this is a tool execution error (not a protocol error).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
}

impl MCPResult {
    /// Creates a successful MCPResult with text content.
    pub fn success(text: &str) -> Self {
        Self {
            content: Some(vec![MCPContent::Text {
                text: text.to_string(),
            }]),
            structured_content: None,
            is_error: Some(false),
        }
    }

    /// Creates a successful MCPResult with text and structured content.
    pub fn success_with_data(text: &str, data: serde_json::Value) -> Self {
        Self {
            content: Some(vec![MCPContent::Text {
                text: text.to_string(),
            }]),
            structured_content: Some(data),
            is_error: Some(false),
        }
    }

    /// Creates a non-error informational MCPResult.
    pub fn informational(message: &str) -> Self {
        Self::success(message)
    }

    /// Creates a non-error informational MCPResult with structured data.
    pub fn informational_with_data(message: &str, data: serde_json::Value) -> Self {
        Self::success_with_data(message, data)
    }

    /// Creates an error MCPResult.
    ///
    /// Sets top-level `is_error` only — content items stay standard `{ type, text }`.
    pub fn error(message: &str) -> Self {
        Self {
            content: Some(vec![MCPContent::Text {
                text: message.to_string(),
            }]),
            structured_content: None,
            is_error: Some(true),
        }
    }

    /// True when this result reports a tool-level failure (MCP CallToolResult.isError).
    pub fn indicates_error(&self) -> bool {
        self.is_error == Some(true)
    }
}

/// Scan raw content JSON for legacy item-level `"isError": true` (pre-cleanup DB rows).
///
/// `MCPContent::Text` no longer has an `is_error` field; serde ignores the unknown key on
/// deserialize. Call this on the raw DB string before typed parse to recover toolError.
pub fn raw_content_json_has_legacy_item_error(content_json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(content_json) else {
        return false;
    };
    let Some(items) = value.as_array() else {
        return false;
    };
    items.iter().any(|item| {
        item.get("type").and_then(|t| t.as_str()) == Some("text")
            && item.get("isError").and_then(|v| v.as_bool()) == Some(true)
    })
}

/// Lift legacy/non-compliant content-item `isError` into top-level `MCPResult.is_error`
/// when deserializing external tool payloads from raw JSON.
pub fn mcp_result_from_value(value: serde_json::Value) -> Result<MCPResult, serde_json::Error> {
    let legacy_item_error = value
        .get("content")
        .and_then(|content| content.as_array())
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("type").and_then(|t| t.as_str()) == Some("text")
                    && item.get("isError").and_then(|v| v.as_bool()) == Some(true)
            })
        });

    let mut result: MCPResult = serde_json::from_value(value)?;
    if legacy_item_error && result.is_error != Some(true) {
        result.is_error = Some(true);
    }
    Ok(result)
}

/// JSON-RPC 2.0 request/response identifier
/// According to JSON-RPC 2.0 spec, id can be a String, Number, or null
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum JsonRpcId {
    String(String),
    Number(i64),
    Null,
}

/// Represents a standard MCP response, compliant with JSON-RPC 2.0.
#[derive(Debug, Serialize, Deserialize)]
pub struct MCPResponse {
    /// The JSON-RPC version string.
    pub jsonrpc: String,
    /// The request identifier (can be String, Number, or null per JSON-RPC 2.0 spec)
    pub id: Option<JsonRpcId>,
    /// The result of the operation, if successful.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<MCPResponseResult>,
    /// The error object, if an error occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<MCPError>,
}

/// Union type for all possible MCP response results based on the method called.
/// This ensures type safety while supporting the polymorphic nature of JSON-RPC.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MCPResponseResult {
    /// Result from tools/call - tool execution result
    ToolCall(MCPResult),
    /// Result from tools/list - list of available tools
    ToolsList { tools: Vec<MCPTool> },
    /// Result from resources/list - list of available resources
    ResourcesList { resources: Vec<MCPResource> },
    /// Result from prompts/list - list of available prompts
    PromptsList { prompts: Vec<MCPPrompt> },
    /// Result from initialize - server capabilities
    Initialize {
        #[serde(rename = "protocolVersion")]
        protocol_version: String,
        capabilities: Box<ServerCapabilities>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[serde(rename = "serverInfo")]
        server_info: Option<ServerInfo>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
    },
    /// Generic fallback for other operations
    Generic(serde_json::Value),
}

/// Server capabilities as defined in MCP protocol
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resources: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompts: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub experimental: Option<serde_json::Value>,
}

/// Server information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

/// MCP Resource definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPResource {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
}

/// MCP Prompt definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MCPPrompt {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Vec<PromptArgument>>,
}

/// Prompt argument definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptArgument {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
}

impl MCPResponse {
    /// Creates a successful `MCPResponse` from a tool call result.
    pub fn success(id: JsonRpcId, result: MCPResult) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            result: Some(MCPResponseResult::ToolCall(result)),
            error: None,
        }
    }

    /// Creates a successful `MCPResponse` with generic result.
    pub fn success_generic(id: JsonRpcId, result: serde_json::Value) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            result: Some(MCPResponseResult::Generic(result)),
            error: None,
        }
    }

    /// Creates an error `MCPResponse`.
    pub fn error(id: JsonRpcId, code: i32, message: &str) -> Self {
        Self {
            jsonrpc: "2.0".to_string(),
            id: Some(id),
            result: None,
            error: Some(MCPError {
                code,
                message: message.to_string(),
                data: None,
            }),
        }
    }
}

/// Represents an active connection to an external MCP server.
#[derive(Debug)]
pub struct MCPConnection {
    /// The `rmcp` client instance for communicating with the server.
    pub client: rmcp::service::RunningService<rmcp::service::RoleClient, ()>,
    /// The server configuration including transport type.
    pub config: MCPServerConfig,
}

/// Options for service context operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceContextOptions {
    /// The session ID for context isolation.
    #[serde(rename = "sessionId", alias = "session_id")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// The assistant ID for context filtering.
    #[serde(rename = "assistantId", alias = "assistant_id")]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assistant_id: Option<String>,
}

/// Relative volatility for prompt ordering.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "camelCase")]
pub enum ContextVolatility {
    /// Rarely changes during a session; keep earlier to maximize cached prefix reuse.
    ///
    /// Stable contexts become part of the cacheable prompt prefix, so their rendered
    /// text must be deterministic for equivalent state. Canonicalize unordered inputs
    /// such as `HashMap`, `HashSet`, directory scans, and similar listings before
    /// formatting them into `context_prompt`.
    Stable,
    /// Changes occasionally, but still worth keeping ahead of the most volatile state.
    #[default]
    Medium,
    /// Frequently changing live state that should be pushed toward the end of the prompt.
    Volatile,
}

/// Represents the service context with structured state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceContext<T = serde_json::Value> {
    /// The context prompt describing the current state.
    pub context_prompt: String,
    /// Optional structured state data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured_state: Option<T>,
    /// Ordering hint used when composing volatile prompt sections.
    #[serde(default)]
    pub volatility: ContextVolatility,
}

impl<T> ServiceContext<T> {
    pub fn new(context_prompt: impl Into<String>) -> Self {
        Self {
            context_prompt: context_prompt.into(),
            structured_state: None,
            volatility: ContextVolatility::default(),
        }
    }

    pub fn with_structured_state(mut self, structured_state: T) -> Self {
        self.structured_state = Some(structured_state);
        self
    }

    pub fn with_volatility(mut self, volatility: ContextVolatility) -> Self {
        self.volatility = volatility;
        self
    }
}

// ========================================
// Channel Protocol Extensions
// ========================================

/// Represents a notification from a channel (notifications/claude/channel)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelNotification {
    pub content: String,
    #[serde(default)]
    pub meta: HashMap<String, String>,
}

/// Represents a permission request from the client (notifications/claude/channel/permission_request)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPermissionRequest {
    pub request_id: String,
    pub tool_name: String,
    pub description: String,
    pub input_preview: String,
}

/// Represents a permission relay verdict (notifications/claude/channel/permission)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPermissionVerdict {
    pub request_id: String,
    pub behavior: String, // "allow" | "deny"
}

/// Runtime metadata about an external MCP server that behaves like a channel.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ChannelServerMetadata {
    pub server_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default)]
    pub supports_permission_relay: bool,
}

// ========================================
// Builtin Server Metadata (UI-facing)
// ========================================

/// UI metadata for builtin MCP servers (matches TypeScript ServiceMetadata interface)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerMetadata {
    /// Human-friendly display name for the UI
    pub display_name: String,
    /// Description of what the server does
    pub description: String,
    /// Optional icon identifier
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Complete information about a builtin server including metadata
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuiltinServerInfo {
    /// Server identifier (e.g., "workspace", "attachments")
    pub name: String,
    /// UI metadata
    pub metadata: BuiltinServerMetadata,
    /// Number of tools this server provides
    pub tool_count: usize,
}

// ========================================
// Unit Tests
// ========================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mcp_config_stdio_serialization() {
        let config = MCPServerConfig {
            name: Some("stdio-server".to_string()),
            transport: TransportConfig::Stdio {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-example".to_string(),
                ],
                env: HashMap::new(),
            },
            authentication: None,
            metadata: None,
            provenance: None,
        };

        let json = serde_json::to_string_pretty(&config).unwrap();
        let deserialized: MCPServerConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.name.as_deref(), Some("stdio-server"));
        match deserialized.transport {
            TransportConfig::Stdio { command, .. } => {
                assert_eq!(command, "npx");
            }
            _ => panic!("Expected Stdio transport"),
        }
    }

    #[test]
    fn test_mcp_config_http_serialization() {
        let config = MCPServerConfig {
            name: Some("http-server".to_string()),
            transport: TransportConfig::Http {
                url: "https://api.example.com/mcp".to_string(),
                protocol_version: "2025-06-18".to_string(),
                session_id: None,
                headers: None,
                enable_sse: Some(false),
                security: None,
            },
            authentication: None,
            metadata: None,
            provenance: None,
        };

        let json = serde_json::to_string_pretty(&config).unwrap();
        let deserialized: MCPServerConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.name.as_deref(), Some("http-server"));
        match deserialized.transport {
            TransportConfig::Http {
                url,
                protocol_version,
                ..
            } => {
                assert_eq!(url, "https://api.example.com/mcp");
                assert_eq!(protocol_version, "2025-06-18");
            }
            _ => panic!("Expected Http transport"),
        }
    }

    #[test]
    fn test_mcp_config_with_oauth_serialization() {
        let config = MCPServerConfig {
            name: Some("oauth-server".to_string()),
            transport: TransportConfig::Http {
                url: "https://api.example.com/mcp".to_string(),
                protocol_version: "2025-06-18".to_string(),
                session_id: None,
                headers: None,
                enable_sse: Some(false),
                security: None,
            },
            authentication: Some(OAuthConfig {
                oauth_type: "oauth2.1".to_string(),
                discovery_url: Some(
                    "https://auth.example.com/.well-known/oauth-authorization-server".to_string(),
                ),
                authorization_endpoint: None,
                token_endpoint: None,
                registration_endpoint: None,
                client_id: Some("test-client".to_string()),
                client_secret: None,
                redirect_uri: Some("libr-agent://oauth/callback".to_string()),
                scopes: Some(vec!["read".to_string(), "write".to_string()]),
                use_pkce: true,
                resource_parameter: None,
                custom_params: None,
            }),
            metadata: Some(ServerMetadata {
                description: Some("Test server with OAuth".to_string()),
                vendor: Some("Example Corp".to_string()),
                version: Some("1.0.0".to_string()),
            }),
            provenance: None,
        };

        let json = serde_json::to_string_pretty(&config).unwrap();
        let deserialized: MCPServerConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(deserialized.name.as_deref(), Some("oauth-server"));
        assert!(deserialized.authentication.is_some());
        assert!(deserialized.metadata.is_some());
    }

    /// Regression: frontend saves transport type as "http-sse", Rust must accept it via alias.
    /// Previously caused a panic in queries.rs when listing external servers.
    #[test]
    fn test_http_sse_alias_deserializes_as_http() {
        let json = r#"{"type":"http-sse","url":"https://mcp.exa.ai/mcp?exaApiKey=test","protocol_version":"2025-06-18"}"#;
        let transport: TransportConfig = serde_json::from_str(json).unwrap();
        match transport {
            TransportConfig::Http { url, .. } => {
                assert_eq!(url, "https://mcp.exa.ai/mcp?exaApiKey=test");
            }
            _ => panic!("Expected Http transport for 'http-sse' type tag"),
        }
    }

    /// Regression: MCPServerConfig with "http-sse" type must not panic during deserialization.
    #[test]
    fn test_mcp_config_http_sse_roundtrip() {
        let raw = r#"{"transport":{"type":"http-sse","url":"https://api.example.com/mcp","protocol_version":"2025-06-18"}}"#;
        let config: MCPServerConfig = serde_json::from_str(raw).unwrap();
        match config.transport {
            TransportConfig::Http { url, .. } => assert_eq!(url, "https://api.example.com/mcp"),
            _ => panic!("Expected Http transport"),
        }
    }

    /// #3757: `video` content parts round-trip like image and audio parts, and
    /// the externalized uri-only form (no inline `data`) deserializes too.
    #[test]
    fn test_mcp_content_video_serialization() {
        let part: MCPContent = serde_json::from_str(
            r#"{"type":"video","data":"RkHL","uri":"file:///clip.mp4","mimeType":"video/mp4"}"#,
        )
        .unwrap();
        match &part {
            MCPContent::Video {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(data.as_deref(), Some("RkHL"));
                assert_eq!(uri.as_deref(), Some("file:///clip.mp4"));
                assert_eq!(mime_type, "video/mp4");
            }
            other => panic!("Expected Video, got {other:?}"),
        }

        let serialized = serde_json::to_string(&part).unwrap();
        let value: serde_json::Value = serde_json::from_str(&serialized).unwrap();
        assert_eq!(value["type"], "video");
        assert_eq!(value["mimeType"], "video/mp4");
        assert_eq!(value["data"], "RkHL");

        let stored: MCPContent = serde_json::from_str(
            r#"{"type":"video","uri":"file:///clip.mp4","mimeType":"video/mp4"}"#,
        )
        .unwrap();
        match stored {
            MCPContent::Video { data, uri, .. } => {
                assert!(data.is_none());
                assert_eq!(uri.as_deref(), Some("file:///clip.mp4"));
            }
            other => panic!("Expected Video, got {other:?}"),
        }
    }
}
