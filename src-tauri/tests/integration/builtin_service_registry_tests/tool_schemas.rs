// Assistant tool schema regression and transport schema tests.
//
// Test bodies moved verbatim from the former monolith (#3446).
use super::harness::*;

// ─── Assistant tool schema regression tests ──────────────────────────────────
// Regression: createAssistant and updateAssistant tool schemas were missing the
// `description` field, so AI agents had no way to set assistant descriptions
// via MCP tools.

#[test]
fn agent_create_tool_name_is_unprefixed() {
    let create_tool = agent_tools::all_tools()
        .into_iter()
        .find(|tool| tool.title.as_deref() == Some("Create Agent Configuration"))
        .expect("create tool must exist");

    assert_eq!(
        create_tool.name, "createAgent",
        "builtin agent tool names use domain prefix (createAgent → agent__createAgent)"
    );
}

#[test]
fn compact_session_context_tool_schema_is_exposed() {
    let compact_tool = agent_tools::all_tools()
        .into_iter()
        .find(|tool| tool.name == "compactSessionContext")
        .expect("compactSessionContext tool must exist");
    let props = extract_object_properties(&compact_tool.input_schema, "compactSessionContext");

    assert!(
        props.contains_key("sessionId"),
        "compactSessionContext input_schema must include 'sessionId'"
    );
    assert!(
        props.contains_key("timeout"),
        "compactSessionContext input_schema must include 'timeout'"
    );
}

#[test]
fn agent_list_tool_schema_supports_verbose_descriptions() {
    let list_tool = agent_tools::all_tools()
        .into_iter()
        .find(|tool| tool.name == "listAgents")
        .expect("listAgents tool must exist");
    let props = extract_object_properties(&list_tool.input_schema, "listAgents");

    assert!(
        props.contains_key("verbose"),
        "list input_schema must include 'verbose'"
    );
}

#[test]
fn message_to_session_tool_schema_supports_inline_waiting() {
    let message_tool = agent_tools::all_tools()
        .into_iter()
        .find(|tool| tool.name == "messageToSession")
        .expect("messageToSession tool must exist");
    let props = extract_object_properties(&message_tool.input_schema, "messageToSession");

    assert!(
        props.contains_key("waitForResponse"),
        "messageToSession input_schema must include 'waitForResponse'"
    );
    assert!(
        props.contains_key("timeout"),
        "messageToSession input_schema must include 'timeout'"
    );
    assert!(
        props.contains_key("reset"),
        "messageToSession input_schema must include 'reset'"
    );
}

#[test]
fn agent_session_tools_describe_reuse_and_reset_boundaries() {
    let tools = agent_tools::all_tools();
    let start_description = tools
        .iter()
        .find(|tool| tool.name == "spawnSession")
        .expect("spawnSession tool must exist")
        .description
        .as_str();
    let message_tool = tools
        .iter()
        .find(|tool| tool.name == "messageToSession")
        .expect("messageToSession tool must exist");
    let message_description = message_tool.description.as_str();
    let message_properties =
        extract_object_properties(&message_tool.input_schema, "messageToSession");
    let reset_description = message_properties
        .get("reset")
        .and_then(|schema| schema.description.as_deref())
        .expect("messageToSession reset schema must have a description");

    assert!(start_description.contains("no suitable existing session"));
    assert!(start_description.contains("agent__messageToSession"));
    assert!(message_description.contains("assign new work"));
    assert!(message_description.contains("same assistant configuration"));
    assert!(message_description.contains("does not clean workspace files"));
    assert!(message_description.contains("may be queued"));
    assert!(reset_description.contains("closes the target browser session"));
}

#[test]
fn delete_session_tool_schema_is_exposed() {
    let delete_tool = agent_tools::all_tools()
        .into_iter()
        .find(|tool| tool.name == "deleteSession")
        .expect("deleteSession tool must exist");
    let props = extract_object_properties(&delete_tool.input_schema, "deleteSession");

    assert!(
        props.contains_key("sessionId"),
        "deleteSession input_schema must include 'sessionId'"
    );
}

fn transport_variants(
    tool: &tauri_mcp_agent_lib::mcp::types::MCPTool,
) -> Vec<tauri_mcp_agent_lib::mcp::schema::JSONSchema> {
    let props = extract_object_properties(&tool.input_schema, &tool.name);
    let transport = props
        .get("transport")
        .unwrap_or_else(|| panic!("{} input_schema must contain transport", tool.name));
    transport
        .one_of
        .clone()
        .unwrap_or_else(|| panic!("{} transport must be a oneOf of variants", tool.name))
}

fn object_required(schema: &tauri_mcp_agent_lib::mcp::schema::JSONSchema) -> Vec<String> {
    match &schema.schema_type {
        JSONSchemaType::Object { required, .. } => required.clone().unwrap_or_default(),
        other => panic!("expected Object schema, got {other:?}"),
    }
}

#[test]
fn tool_transport_schema_requires_command_for_stdio_and_url_for_http() {
    for tool in [
        tool_tools::register_server_tool(),
        tool_tools::update_server_tool(),
    ] {
        let variants = transport_variants(&tool);
        assert_eq!(
            variants.len(),
            2,
            "{}: expected stdio and http variants",
            tool.name
        );

        let stdio = &variants[0];
        let stdio_props = extract_object_properties(stdio, "stdio transport");
        assert_eq!(
            stdio_props.get("type").and_then(|t| t.const_value.clone()),
            Some(json!("stdio")),
            "{}: stdio variant must pin type to 'stdio'",
            tool.name
        );
        assert!(object_required(stdio).contains(&"command".to_string()));
        assert!(!stdio_props.contains_key("url"));

        let http = &variants[1];
        let http_props = extract_object_properties(http, "http transport");
        assert_eq!(
            http_props.get("type").and_then(|t| t.enum_values.clone()),
            Some(vec![json!("http"), json!("http-sse")]),
            "{}: http variant must accept http and http-sse",
            tool.name
        );
        assert!(object_required(http).contains(&"url".to_string()));
        assert!(!http_props.contains_key("command"));
    }
}

#[test]
fn tool_transport_schema_allows_env_and_header_maps() {
    let register_tool = tool_tools::register_server_tool();
    let variants = transport_variants(&register_tool);

    for (variant, key) in [(&variants[0], "env"), (&variants[1], "headers")] {
        let variant_props = extract_object_properties(variant, "transport variant");
        let field = variant_props
            .get(key)
            .unwrap_or_else(|| panic!("transport variant missing '{key}'"));

        match &field.schema_type {
            JSONSchemaType::Object {
                additional_properties,
                ..
            } => assert_eq!(
                *additional_properties,
                Some(
                    tauri_mcp_agent_lib::mcp::schema::JSONSchemaAdditionalProperties::Boolean(true)
                ),
                "{key} must allow arbitrary key/value pairs"
            ),
            other => panic!("{key} should be an object map, got {other:?}"),
        }
    }
}
