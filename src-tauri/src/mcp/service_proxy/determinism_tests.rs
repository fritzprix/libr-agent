//! Regression tests for deterministic tool ordering (issue #3315).
//!
//! `MCPServiceProxy` keeps builtin servers and per-session external tool
//! caches in `HashMap`s, and `collect_available_tools` flattens them into the
//! LLM `tools` array. Provider prompt caches hash the serialized `tools`
//! array in exact order (`OpenAi::prompt_cache_key` uses
//! `stable_stringify`, which preserves JSON array order), so collection must
//! not depend on `HashMap` iteration order.

use super::MCPServiceProxy;
use crate::agent::tools::collect_available_tools;
use crate::mcp::builtin::BuiltinMCPServer;
use crate::mcp::schema::JSONSchema;
use crate::mcp::types::{MCPResult, MCPTool};
use crate::mcp::MCPServiceProxyManager;
use crate::session::SessionManager;
use async_trait::async_trait;
use llm_client::{ChatProvider, ChatRequest, Endpoint, OpenAi, ToolSpec};
use serde_json::{json, Value};
use std::sync::Arc;
use tempfile::TempDir;

/// Minimal tool carrying only the fields the ordering invariant depends on.
fn tool(name: &str) -> MCPTool {
    MCPTool {
        name: name.to_string(),
        title: None,
        description: format!("test tool {name}"),
        input_schema: JSONSchema::null(),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

/// Same mapping the production executor uses to turn MCP tools into LLM tool
/// specs (`agent/llm/rust_executor/convert.rs::tool_spec`).
fn tool_specs(tools: &[MCPTool]) -> Vec<ToolSpec> {
    tools
        .iter()
        .map(|tool| ToolSpec {
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters: serde_json::to_value(&tool.input_schema).unwrap_or_else(|_| json!({})),
        })
        .collect()
}

/// Builtin server stand-in returning a fixed, deliberately scrambled tool list.
#[derive(Debug)]
struct FakeServer {
    id: String,
    tools: Vec<MCPTool>,
}

#[async_trait]
impl BuiltinMCPServer for FakeServer {
    fn name(&self) -> &str {
        &self.id
    }

    fn description(&self) -> &str {
        "fake server for determinism tests"
    }

    fn tools(&self) -> Vec<MCPTool> {
        self.tools.clone()
    }

    async fn call_tool(
        &self,
        _tool_name: &str,
        _args: Value,
        _session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        Err("FakeServer::call_tool is not used by these tests".to_string())
    }
}

/// Build `(server_id, server)` pairs in the given order so each proxy can be
/// assembled with a different `HashMap` insertion order.
fn fake_servers(order: &[(&str, &[&str])]) -> Vec<(String, Box<dyn BuiltinMCPServer>)> {
    order
        .iter()
        .map(|(id, tool_names)| {
            (
                id.to_string(),
                Box::new(FakeServer {
                    id: id.to_string(),
                    tools: tool_names.iter().map(|name| tool(name)).collect(),
                }) as Box<dyn BuiltinMCPServer>,
            )
        })
        .collect()
}

fn tool_names(tools: &[MCPTool]) -> Vec<&str> {
    tools.iter().map(|tool| tool.name.as_str()).collect()
}

fn json_bytes(tools: &[MCPTool]) -> String {
    serde_json::to_string(tools).expect("MCPTool serializes")
}

#[test]
fn builtin_tool_ids_are_sorted_regardless_of_insertion_order() {
    let first = MCPServiceProxy::for_test(
        "session-order-a",
        fake_servers(&[("zeta", &["z1"]), ("alpha", &["a1"]), ("mid", &["m1"])]),
    );
    let second = MCPServiceProxy::for_test(
        "session-order-b",
        fake_servers(&[("alpha", &["a1"]), ("mid", &["m1"]), ("zeta", &["z1"])]),
    );

    assert_eq!(first.builtin_tool_ids(), second.builtin_tool_ids());
    assert_eq!(
        first.builtin_tool_ids(),
        vec!["alpha".to_string(), "mid".to_string(), "zeta".to_string()]
    );
}

#[test]
fn builtin_server_tools_are_sorted_by_prefixed_name() {
    let proxy = MCPServiceProxy::for_test(
        "session-sort",
        fake_servers(&[("srv", &["zeta_tool", "alpha_tool", "mid_tool"])]),
    );

    assert_eq!(
        tool_names(&proxy.get_builtin_server_tools("srv")),
        vec!["srv__alpha_tool", "srv__mid_tool", "srv__zeta_tool"]
    );
}

#[tokio::test]
async fn session_stdio_tools_are_deterministic_across_insertion_orders() {
    let first = MCPServiceProxy::for_test("stdio-a", vec![]);
    let second = MCPServiceProxy::for_test("stdio-b", vec![]);

    first
        .set_session_stdio_tools("zebra".to_string(), vec![tool("t2"), tool("t1")])
        .await;
    first
        .set_session_stdio_tools("alpha".to_string(), vec![tool("t4"), tool("t3")])
        .await;
    second
        .set_session_stdio_tools("alpha".to_string(), vec![tool("t3"), tool("t4")])
        .await;
    second
        .set_session_stdio_tools("zebra".to_string(), vec![tool("t1"), tool("t2")])
        .await;

    let first_tools = first.get_session_stdio_tools().await;
    let second_tools = second.get_session_stdio_tools().await;

    assert_eq!(json_bytes(&first_tools), json_bytes(&second_tools));
    assert_eq!(
        tool_names(&first_tools),
        vec!["t3", "t4", "t1", "t2"],
        "servers in sorted name order, tools sorted within each server"
    );
}

#[tokio::test]
async fn session_http_tools_are_deterministic_across_insertion_orders() {
    let first = MCPServiceProxy::for_test("http-a", vec![]);
    let second = MCPServiceProxy::for_test("http-b", vec![]);

    first
        .set_session_http_tools("zebra".to_string(), vec![tool("t2"), tool("t1")])
        .await;
    first
        .set_session_http_tools("alpha".to_string(), vec![tool("t4"), tool("t3")])
        .await;
    second
        .set_session_http_tools("alpha".to_string(), vec![tool("t3"), tool("t4")])
        .await;
    second
        .set_session_http_tools("zebra".to_string(), vec![tool("t1"), tool("t2")])
        .await;

    let first_tools = first.get_session_http_tools().await;
    let second_tools = second.get_session_http_tools().await;

    assert_eq!(json_bytes(&first_tools), json_bytes(&second_tools));
    assert_eq!(
        tool_names(&first_tools),
        vec!["t3", "t4", "t1", "t2"],
        "servers in sorted name order, tools sorted within each server"
    );
}

/// Build a manager holding one proxy assembled from the given servers and
/// external tool caches. Mirrors what session creation produces, minus real
/// servers. The returned `TempDir` keeps the SessionManager base directory
/// alive for the test duration and is removed when the test ends.
async fn manager_with_proxy(
    session_id: &str,
    builtin_order: &[(&str, &[&str])],
    stdio_order: &[(&str, Vec<MCPTool>)],
    http_order: &[(&str, Vec<MCPTool>)],
) -> (Arc<MCPServiceProxyManager>, TempDir) {
    let db = sea_orm::Database::connect("sqlite::memory:")
        .await
        .expect("in-memory sqlite connects");
    let base_dir = tempfile::tempdir().expect("temp dir for SessionManager");
    let session_manager = SessionManager::new_with_base_dir(base_dir.path().to_path_buf())
        .expect("session manager with temp dir");
    let manager = Arc::new(MCPServiceProxyManager::new(
        Arc::new(db),
        Arc::new(session_manager),
    ));

    let proxy = MCPServiceProxy::for_test(session_id, fake_servers(builtin_order));
    for (server_name, tools) in stdio_order {
        proxy
            .set_session_stdio_tools(server_name.to_string(), tools.clone())
            .await;
    }
    for (server_name, tools) in http_order {
        proxy
            .set_session_http_tools(server_name.to_string(), tools.clone())
            .await;
    }
    manager
        .insert_proxy_for_test(session_id, Arc::new(proxy))
        .await;
    (manager, base_dir)
}

#[tokio::test]
async fn collect_available_tools_is_byte_identical_across_separate_managers() {
    let session_id = "session-determinism";
    let (first, _first_dir) = manager_with_proxy(
        session_id,
        &[("zeta", &["z1"]), ("alpha", &["a2", "a1"])],
        &[
            ("zebra", vec![tool("t2"), tool("t1")]),
            ("alpha", vec![tool("t4")]),
        ],
        &[
            ("gamma", vec![tool("h3")]),
            ("beta", vec![tool("h2"), tool("h1")]),
        ],
    )
    .await;
    let (second, _second_dir) = manager_with_proxy(
        session_id,
        &[("alpha", &["a1", "a2"]), ("zeta", &["z1"])],
        &[
            ("alpha", vec![tool("t4")]),
            ("zebra", vec![tool("t1"), tool("t2")]),
        ],
        &[
            ("beta", vec![tool("h1"), tool("h2")]),
            ("gamma", vec![tool("h3")]),
        ],
    )
    .await;

    let first_tools = collect_available_tools(session_id, &first)
        .await
        .expect("collect from first manager");
    let second_tools = collect_available_tools(session_id, &second)
        .await
        .expect("collect from second manager");

    assert_eq!(
        json_bytes(&first_tools),
        json_bytes(&second_tools),
        "same configuration must serialize to the exact same tools array"
    );
    assert_eq!(
        tool_names(&first_tools),
        vec![
            "alpha__a1",
            "alpha__a2",
            "zeta__z1",
            "t4",
            "t1",
            "t2",
            "h1",
            "h2",
            "h3"
        ],
        "builtin servers sorted (tools sorted within), then stdio, then http"
    );

    // The collected tools feed the provider request body, whose array order
    // drives `OpenAi::prompt_cache_key` (issue #3315): both managers must
    // produce identical `tools` and `prompt_cache_key` in the built body.
    let provider = OpenAi {
        endpoint: Endpoint {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: None,
        },
    };
    let request_for = |tools: &[MCPTool]| ChatRequest {
        model: "gpt-5".to_string(),
        system_prompt: Some("determinism test".to_string()),
        tools: tool_specs(tools),
        ..Default::default()
    };
    let first_body = provider.build_body(&request_for(&first_tools));
    let second_body = provider.build_body(&request_for(&second_tools));

    assert!(
        first_body["tools"]
            .as_array()
            .is_some_and(|array| !array.is_empty()),
        "body must carry the tools array"
    );
    assert!(
        first_body["prompt_cache_key"]
            .as_str()
            .is_some_and(|key| !key.is_empty()),
        "official OpenAI endpoint must produce a prompt_cache_key"
    );
    assert_eq!(first_body["tools"], second_body["tools"]);
    assert_eq!(
        first_body["prompt_cache_key"], second_body["prompt_cache_key"],
        "prompt cache keys must be identical across separately constructed proxies"
    );
}
