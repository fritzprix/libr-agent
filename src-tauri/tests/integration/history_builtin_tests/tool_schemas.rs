//! History tool schema regression tests (#3681): status-filter and
//! runtime-default schema assertions. Test bodies moved verbatim from the
//! former `history_builtin_tests.rs` monolith.
use super::harness::*;

#[test]
fn history_list_tool_status_filter_has_no_default() {
    let list_tool = HistoryServer::tools_static()
        .into_iter()
        .find(|tool| tool.name == "listSessions")
        .expect("list tool should exist");

    let properties = match &list_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected object schema, got {other:?}"),
    };

    let status_schema = properties
        .get("status")
        .expect("list tool should expose status filter");
    assert!(
        status_schema.default.is_none(),
        "optional status filter must not imply a default value"
    );
}

#[test]
fn history_tool_schemas_expose_runtime_defaults() {
    let tools = HistoryServer::tools_static();

    let list_tool = tools
        .iter()
        .find(|tool| tool.name == "listSessions")
        .expect("list tool should exist");
    let read_session_tool = tools
        .iter()
        .find(|tool| tool.name == "readSession")
        .expect("readSession tool should exist");
    let read_message_tool = tools
        .iter()
        .find(|tool| tool.name == "readMessage")
        .expect("readMessage tool should exist");
    let search_tool = tools
        .iter()
        .find(|tool| tool.name == "searchHistory")
        .expect("search tool should exist");

    let list_properties = match &list_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected list object schema, got {other:?}"),
    };
    assert_eq!(list_properties["page"].default, Some(json!(1)));
    assert_eq!(list_properties["pageSize"].default, Some(json!(20)));

    let read_session_properties = match &read_session_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected readSession object schema, got {other:?}"),
    };
    assert_eq!(read_session_properties["page"].default, Some(json!(1)));
    assert_eq!(read_session_properties["pageSize"].default, Some(json!(50)));
    assert_eq!(
        read_session_properties["order"].default,
        Some(json!("desc"))
    );

    let read_message_properties = match &read_message_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected readMessage object schema, got {other:?}"),
    };
    assert_eq!(
        read_message_properties["maxChars"].default,
        Some(json!(50000))
    );

    let search_properties = match &search_tool.input_schema.schema_type {
        JSONSchemaType::Object {
            properties: Some(properties),
            ..
        } => properties,
        other => panic!("expected search object schema, got {other:?}"),
    };
    assert_eq!(search_properties["page"].default, Some(json!(1)));
    assert_eq!(search_properties["pageSize"].default, Some(json!(20)));
}
