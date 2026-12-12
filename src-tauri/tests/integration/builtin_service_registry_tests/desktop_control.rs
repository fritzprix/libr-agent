// Desktop server tool and computer-control tests.
//
// Test bodies moved verbatim from the former monolith (#3446).
use super::harness::*;

// ─── Desktop service tests ───────────────────────────────────────────────────

#[tokio::test]
async fn desktop_server_tools_schema_exposure() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();
    let tools = server.tools();
    assert_eq!(tools.len(), 1);

    let tool = &tools[0];
    assert_eq!(tool.name, "computerControl");
    assert!(tool.description.contains("Supported actions:"));

    let schema_json = serde_json::to_value(&tool.input_schema).unwrap();
    let props = schema_json
        .get("properties")
        .and_then(|v| v.as_object())
        .unwrap();

    assert!(props.contains_key("action"));
    assert!(props.contains_key("display_index"));
    assert!(props.contains_key("origin_x"));
    assert!(props.contains_key("origin_y"));
    assert!(props.contains_key("x"));
    assert!(props.contains_key("y"));
    assert!(props.contains_key("button"));
    assert!(props.contains_key("text"));
    assert!(props.contains_key("key"));
    assert!(props.contains_key("modifiers"));
    assert!(props.contains_key("scroll_amount"));
}

#[tokio::test]
async fn desktop_computer_control_is_configured_in_sensitive_tools() {
    let default_config_str =
        include_str!("../../../src/mcp/builtin/workspace/sensitive_tools.json");
    let config: serde_json::Value = serde_json::from_str(default_config_str).expect("valid json");
    let reqs = config
        .get("requires_approval")
        .and_then(|v| v.as_array())
        .expect("requires_approval array");

    assert!(
        reqs.iter()
            .any(|v| v.as_str() == Some("desktop__computerControl")),
        "desktop__computerControl must be listed in requires_approval"
    );

    assert!(
        tauri_mcp_agent_lib::agent::tool_approvals::is_approval_required(
            "desktop__computerControl"
        )
        .await,
        "runtime approval policy must require approval for desktop__computerControl"
    );
}

#[tokio::test]
async fn desktop_computer_control_rejects_missing_action() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();
    let res = server
        .call_tool("computerControl", json!({}), None)
        .await
        .expect("handler must return Ok(MCPResult)");

    assert_eq!(res.is_error, Some(true));
    let text = res
        .content
        .as_ref()
        .and_then(|c| {
            c.iter().find_map(|item| match item {
                MCPContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
        })
        .unwrap_or("");
    assert!(text.contains("Missing required parameter 'action'"));
}

#[tokio::test]
async fn desktop_computer_control_rejects_invalid_action() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();
    let res = server
        .call_tool("computerControl", json!({ "action": "fly_to_moon" }), None)
        .await
        .expect("handler must return Ok(MCPResult)");

    assert_eq!(res.is_error, Some(true));
    let text = res
        .content
        .as_ref()
        .and_then(|c| {
            c.iter().find_map(|item| match item {
                MCPContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
        })
        .unwrap_or("");
    assert!(text.contains("Unknown action 'fly_to_moon'"));
}

#[tokio::test]
async fn desktop_computer_control_rejects_invalid_coordinates() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();

    // Incomplete coordinates for move (only x without y)
    let res_missing_y = server
        .call_tool(
            "computerControl",
            json!({ "action": "move", "x": 100 }),
            None,
        )
        .await
        .expect("handler must return Ok(MCPResult)");
    assert_eq!(res_missing_y.is_error, Some(true));

    // Incomplete coordinates for move (only y without x)
    let res_missing_x = server
        .call_tool(
            "computerControl",
            json!({ "action": "move", "y": 100 }),
            None,
        )
        .await
        .expect("handler must return Ok(MCPResult)");
    assert_eq!(res_missing_x.is_error, Some(true));
}

#[tokio::test]
async fn desktop_computer_control_rejects_missing_action_parameters() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();

    // Missing text for type
    let res_type = server
        .call_tool("computerControl", json!({ "action": "type" }), None)
        .await
        .expect("must return Ok(MCPResult)");
    assert_eq!(res_type.is_error, Some(true));

    // Exceeding text length limit for type (> 10,000 chars)
    let long_text = "a".repeat(10_001);
    let res_long_type = server
        .call_tool(
            "computerControl",
            json!({ "action": "type", "text": long_text }),
            None,
        )
        .await
        .expect("must return Ok(MCPResult)");
    assert_eq!(res_long_type.is_error, Some(true));

    // Missing key for key
    let res_key = server
        .call_tool("computerControl", json!({ "action": "key" }), None)
        .await
        .expect("must return Ok(MCPResult)");
    assert_eq!(res_key.is_error, Some(true));

    // Missing scroll_amount for scroll
    let res_scroll = server
        .call_tool("computerControl", json!({ "action": "scroll" }), None)
        .await
        .expect("must return Ok(MCPResult)");
    assert_eq!(res_scroll.is_error, Some(true));
}

#[tokio::test]
async fn desktop_computer_control_rejects_partial_origin() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::DesktopServer;
    use tauri_mcp_agent_lib::mcp::builtin::BuiltinMCPServer;

    let server = DesktopServer::new();
    let res = server
        .call_tool(
            "computerControl",
            json!({ "action": "move", "x": 10, "y": 10, "origin_x": 100 }),
            None,
        )
        .await
        .expect("must return Ok(MCPResult)");
    assert_eq!(res.is_error, Some(true));
    let text = res
        .content
        .as_ref()
        .and_then(|c| {
            c.iter().find_map(|item| match item {
                MCPContent::Text { text } => Some(text.as_str()),
                _ => None,
            })
        })
        .unwrap_or("");
    assert!(
        text.contains("origin_x") && text.contains("origin_y"),
        "partial origin must require both fields: {text}"
    );
}

#[test]
fn desktop_image_coord_mapping_converts_origin_and_scale() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::handlers::resolve_image_coord_mapping;

    // Origin + explicit scales (identity-default coverage lives in
    // `desktop_image_coord_default_scales_are_identity`).
    let scaled = resolve_image_coord_mapping(&json!({
        "origin_x": 100,
        "origin_y": 200,
        "width_scale": 0.5,
        "height_scale": 2.0
    }))
    .expect("valid scaled mapping")
    .expect("mapping should be present");
    assert_eq!(scaled.to_absolute(10, 15), (105, 230));

    // Negative origin / negative image coordinates are allowed (multi-monitor left/above primary).
    let negative = resolve_image_coord_mapping(&json!({
        "origin_x": -1920,
        "origin_y": -100
    }))
    .expect("valid negative origin mapping")
    .expect("mapping should be present");
    assert_eq!(negative.to_absolute(-50, 0), (-1970, -100));

    assert!(resolve_image_coord_mapping(&json!({ "origin_x": 100 }))
        .expect_err("partial origin")
        .contains("origin_y"));
    assert!(
        resolve_image_coord_mapping(&json!({ "origin_x": "left", "origin_y": 0 }))
            .expect_err("non-integer origin")
            .contains("origin_x")
    );
    assert!(resolve_image_coord_mapping(&json!({
        "origin_x": 0,
        "origin_y": 0,
        "width_scale": 0.0,
        "height_scale": 1.0
    }))
    .expect_err("non-positive scale")
    .contains("width_scale"));
}

/// Regression: omitted scales must default to identity (1.0), never 1/scale_factor.
/// Both origin and display_index paths share `resolve_image_to_absolute_scales`,
/// so this guards the bug in CI without requiring a physical monitor.
#[test]
fn desktop_image_coord_default_scales_are_identity() {
    use tauri_mcp_agent_lib::mcp::builtin::desktop::handlers::{
        resolve_image_coord_mapping, resolve_image_to_absolute_scales,
        DEFAULT_IMAGE_TO_ABSOLUTE_SCALE,
    };

    assert_eq!(
        DEFAULT_IMAGE_TO_ABSOLUTE_SCALE, 1.0,
        "identity default required so DPI is not double-applied"
    );
    assert_eq!(resolve_image_to_absolute_scales(None, None), (1.0, 1.0));
    assert_eq!(
        resolve_image_to_absolute_scales(Some(0.5), Some(2.0)),
        (0.5, 2.0)
    );

    // Origin path (no monitor needed) must use the same shared default.
    let mapping = resolve_image_coord_mapping(&json!({
        "origin_x": 100,
        "origin_y": 200
    }))
    .expect("valid origin mapping")
    .expect("mapping should be present");
    assert_eq!(mapping.width_scale, DEFAULT_IMAGE_TO_ABSOLUTE_SCALE);
    assert_eq!(mapping.height_scale, DEFAULT_IMAGE_TO_ABSOLUTE_SCALE);
    assert_eq!(mapping.to_absolute(10, 20), (110, 220));
    // Previously 200% DPI + 1/scale_factor mapped (352, 1772) → (176, 886).
    assert_eq!(mapping.to_absolute(352, 1772), (452, 1972));
}
