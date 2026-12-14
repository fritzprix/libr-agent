// Shared imports and helpers for the builtin_service_registry_tests parts.
pub use std::collections::HashMap;

pub use serde_json::json;
pub use tauri_mcp_agent_lib::agent::state::PendingToolExecution;
pub use tauri_mcp_agent_lib::agent::tools::{
    canonicalize_builtin_service_alias, classify_tool_result, create_error_tool_result,
    create_tool_result_message, create_tool_result_message_with_content, extract_builtin_tool_ids,
    runtime_allowed_builtin_service_aliases_from_value, ToolResultAcceptance,
};
pub use tauri_mcp_agent_lib::agent::AgentConfig;
pub use tauri_mcp_agent_lib::mcp::builtin::agent::tools as agent_tools;
pub use tauri_mcp_agent_lib::mcp::builtin::service_id::{
    BuiltinServiceId, BUILTIN_SERVICE_REGISTRY, CORE_BUILTIN_SERVICE_ALIASES,
};
pub use tauri_mcp_agent_lib::mcp::builtin::tool::tools as tool_tools;
pub use tauri_mcp_agent_lib::mcp::builtin::ui::tools as ui_tools;
pub use tauri_mcp_agent_lib::mcp::schema::JSONSchemaType;
pub use tauri_mcp_agent_lib::mcp::server::tools::{
    get_static_tools_for_server, list_available_builtin_server_definitions,
};
pub use tauri_mcp_agent_lib::mcp::types::MCPContent;

// ─── Test helpers ────────────────────────────────────────────────────────────

pub fn mock_agent_config(aliases: Option<Vec<&str>>) -> AgentConfig {
    AgentConfig {
        id: Some("assistant-test".to_string()),
        name: "Test Assistant".to_string(),
        description: None,
        system_prompt: "You are helpful".to_string(),
        mcp_server_ids: Vec::new(),
        allowed_built_in_service_aliases: aliases.map(|values| {
            values
                .into_iter()
                .map(|v| {
                    BuiltinServiceId::from_alias(v)
                        .unwrap_or_else(|| panic!("unknown alias in test: {v}"))
                })
                .collect()
        }),
        max_tokens: None,
        max_depth: None,
        max_fanout: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
    }
}

pub fn mock_pending_execution(expected: &[&str], completed: &[&str]) -> PendingToolExecution {
    PendingToolExecution {
        message_id: "msg-1".to_string(),
        total_expected: expected.len(),
        tool_names: HashMap::new(),
        expected_tool_call_ids: expected.iter().map(|id| (*id).to_string()).collect(),
        completed_tool_call_ids: completed.iter().map(|id| (*id).to_string()).collect(),
        deferred_history_append: Vec::new(),
    }
}

// ─── classify_tool_result tests ──────────────────────────────────────────────

/// Extracts the properties map from an object-type `JSONSchema`, panicking
/// with a helpful message if the schema is not an Object variant.
pub fn extract_object_properties(
    schema: &tauri_mcp_agent_lib::mcp::schema::JSONSchema,
    context: &str,
) -> tauri_mcp_agent_lib::mcp::schema::SchemaProperties {
    match &schema.schema_type {
        tauri_mcp_agent_lib::mcp::schema::JSONSchemaType::Object { properties, .. } => properties
            .clone()
            .unwrap_or_else(|| panic!("{context}: input_schema has no properties")),
        other => panic!("{context}: expected Object schema, got {other:?}"),
    }
}
