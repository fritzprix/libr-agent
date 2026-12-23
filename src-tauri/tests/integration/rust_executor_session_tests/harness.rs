use crate::common;
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::events::AgentEvent;
use tauri_mcp_agent_lib::agent::llm::rust_executor::{Endpoint, ExecutorConfig, ResponseSink};
use tauri_mcp_agent_lib::agent::llm::types::{
    AgentRuntimeError, CompactRequest, CompactionParentRequest, CompletionRequest,
};
use tauri_mcp_agent_lib::agent::session_manager::CompactStreamMeta;
use tauri_mcp_agent_lib::mcp::schema::{JSONSchema, JSONSchemaType};
use tauri_mcp_agent_lib::mcp::types::{MCPContent, MCPTool};
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{SettingsRepository, SqliteSettingsRepository};
use tauri_mcp_agent_lib::{init_concurrency_gate, set_settings_repository};
use tokio::sync::Mutex as AsyncMutex;
use warp::Filter;

pub static TEST_GUARD: AsyncMutex<()> = AsyncMutex::const_new(());

pub const PROVIDER: &str = "custom:mock";

pub(super) const WAIT: Duration = Duration::from_secs(20);

/// A loopback server that answers from a script and keeps every request body.
pub struct MockProvider {
    pub endpoint: Endpoint,
    pub requests: Arc<Mutex<Vec<Value>>>,
}

pub(super) fn sse(chunks: &[Value]) -> warp::http::Response<String> {
    let mut body: String = chunks
        .iter()
        .map(|chunk| format!("data: {chunk}\n\n"))
        .collect();
    body.push_str("data: [DONE]\n\n");
    warp::http::Response::builder()
        .header("content-type", "text/event-stream")
        .body(body)
        .unwrap()
}

/// The rust executor acquires the global concurrency gate on every
/// completion. The app initializes it during setup; integration tests must
/// do the same. Every shared setup helper calls this (idempotent — a second
/// init only logs a warning).
fn init_gate() {
    init_concurrency_gate(ConcurrencyGate::new(
        DEFAULT_MAX_ACTIVE_PROCESSES,
        DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));
}

/// `replies[n]` answers the n-th request; the last one repeats after that.
pub async fn mock_provider(replies: Vec<Vec<Value>>) -> MockProvider {
    init_gate();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let counter = Arc::new(AtomicUsize::new(0));
    let route = warp::post()
        .and(warp::path!("v1" / "chat" / "completions"))
        .and(warp::body::json())
        .map(move |body: Value| {
            seen.lock().unwrap().push(body);
            let index = counter
                .fetch_add(1, Ordering::SeqCst)
                .min(replies.len() - 1);
            sse(&replies[index])
        });
    let (addr, server): (SocketAddr, _) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    MockProvider {
        endpoint: Endpoint {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
        },
        requests,
    }
}

/// A loopback server that records POST /v1/messages (the Anthropic Messages
/// path, `{base_url}/messages`) and answers with an empty Messages body.
pub(super) async fn mock_anthropic_messages() -> (Endpoint, Arc<Mutex<Vec<Value>>>) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let route = warp::post()
        .and(warp::path!("v1" / "messages"))
        .and(warp::body::json())
        .map(move |body: Value| {
            seen.lock().unwrap().push(body);
            warp::reply::json(&json!({"content": []}))
        });
    let (addr, server): (SocketAddr, _) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    (
        Endpoint {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
        },
        requests,
    )
}

pub fn text_reply(text: &str) -> Vec<Value> {
    vec![
        json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}}),
    ]
}

/// `text_reply` with `prompt_tokens_details.cached_tokens` set (#3298).
pub(super) fn text_reply_with_cache(text: &str, cached_tokens: u64) -> Vec<Value> {
    vec![
        json!({"choices":[{"delta":{"content":text},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16,"prompt_tokens_details":{"cached_tokens":cached_tokens}}}),
    ]
}

pub(super) fn empty_reply() -> Vec<Value> {
    vec![
        json!({"choices":[{"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":1,"completion_tokens":0,"total_tokens":1}}),
    ]
}

pub async fn install_settings(pairs: &[(&str, Value)]) -> SqliteSettingsRepository {
    let db = common::setup_test_db_with_migrations().await;
    let repo = SqliteSettingsRepository::new(db);
    for (key, value) in pairs {
        repo.set(key, value.clone()).await.expect("set setting");
    }
    set_settings_repository(repo.clone());
    repo
}

/// A loopback server that always answers POST /v1/chat/completions with
/// `status`, and keeps the request bodies it saw.
pub(super) async fn failing_provider(status: u16) -> (Endpoint, Arc<Mutex<Vec<Value>>>) {
    init_gate();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let seen = requests.clone();
    let route = warp::post()
        .and(warp::path!("v1" / "chat" / "completions"))
        .and(warp::body::json())
        .map(move |body: Value| {
            seen.lock().unwrap().push(body);
            warp::reply::with_status(
                "provider exploded".to_string(),
                warp::http::StatusCode::from_u16(status).unwrap(),
            )
        });
    let (addr, server): (SocketAddr, _) = warp::serve(route).bind_ephemeral(([127, 0, 0, 1], 0));
    tokio::spawn(server);
    (
        Endpoint {
            base_url: format!("http://{addr}/v1"),
            api_key: None,
        },
        requests,
    )
}

pub fn tool_call_reply(name: &str) -> Vec<Value> {
    vec![
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":name,"arguments":"{}"}}]},"finish_reason":"tool_calls"}]}),
        json!({"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":3,"total_tokens":13}}),
    ]
}

/// Records what the executor delivers.
#[derive(Default)]
pub struct RecordingSink {
    pub responses: Mutex<Vec<Message>>,
    pub(super) stream_events: Mutex<Vec<AgentEvent>>,
    pub(super) llm_errors: Mutex<Vec<AgentRuntimeError>>,
    pub compactions: Mutex<Vec<(String, CompactStreamMeta)>>,
    pub(super) compact_errors: Mutex<Vec<String>>,
    pub(super) fallback_notices: Mutex<Vec<AgentEvent>>,
    /// Names in delivery order, so a test can check what was emitted first.
    pub(super) events: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ResponseSink for RecordingSink {
    fn llm_stream_delta(&self, event: AgentEvent) {
        self.stream_events.lock().unwrap().push(event);
    }
    fn llm_stream_reset(&self, event: AgentEvent) {
        // Same ordered list as the deltas, so a test can check that a reset
        // falls between the discarded attempt and the retry's answer.
        self.stream_events.lock().unwrap().push(event);
    }
    fn llm_fallback_notice(&self, event: AgentEvent) {
        self.fallback_notices.lock().unwrap().push(event);
        self.events
            .lock()
            .unwrap()
            .push("llm_fallback_notice".to_string());
    }
    async fn llm_response(&self, _session_id: String, message: Message) -> Result<(), String> {
        self.events.lock().unwrap().push("llm_response".to_string());
        self.responses.lock().unwrap().push(message);
        Ok(())
    }
    async fn llm_error(&self, _session_id: String, error: AgentRuntimeError) -> Result<(), String> {
        self.llm_errors.lock().unwrap().push(error);
        Ok(())
    }
    async fn compact_response(
        &self,
        _session_id: &str,
        _request: &CompactRequest,
        summary: String,
        meta: CompactStreamMeta,
    ) -> Result<(), String> {
        self.compactions.lock().unwrap().push((summary, meta));
        Ok(())
    }
    async fn compact_error(
        &self,
        _session_id: String,
        error: AgentRuntimeError,
    ) -> Result<(), String> {
        self.compact_errors
            .lock()
            .unwrap()
            .push(error.display_message);
        Ok(())
    }
}

pub async fn wait_for(what: &str, check: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

pub fn message(session_id: &str, id: &str, role: &str, text: &str, created_at: i64) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: role.to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at,
        updated_at: created_at,
        source: None,
        error: None,
        metadata: None,
    }
}

pub fn text_of(message: &Message) -> String {
    message
        .content
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

pub fn request(
    session_id: &str,
    response_id: &str,
    provider: &str,
    messages: Vec<Message>,
) -> CompletionRequest {
    CompletionRequest {
        session_id: session_id.to_string(),
        response_message_id: response_id.to_string(),
        messages,
        model: "mock-model".to_string(),
        provider: provider.to_string(),
        system_prompt: Some("rust executor test".to_string()),
        max_tokens: None,
        available_tools: None,
    }
}

pub fn config(endpoint: Endpoint) -> ExecutorConfig {
    init_gate();
    ExecutorConfig::new(Some(endpoint))
}

/// The delivery target a test hands to `dispatch_*` in place of the session
/// manager that production finds in app state.
pub fn deliver_to(sink: &Arc<RecordingSink>) -> impl FnOnce() -> Option<Arc<dyn ResponseSink>> {
    init_gate();
    let sink: Arc<dyn ResponseSink> = sink.clone();
    move || Some(sink)
}

pub(super) fn compact_request(session_id: &str) -> CompactRequest {
    CompactRequest {
        session_id: session_id.to_string(),
        session_name: "test session".to_string(),
        messages: vec![
            message(session_id, "u1", "user", "hello", 1_000),
            message(session_id, "a1", "assistant", "hi", 2_000),
        ],
        to_id: "compact-1".to_string(),
        compacted_delta_count: 2,
        parent_request: Some(CompactionParentRequest {
            model: "mock-model".to_string(),
            provider: PROVIDER.to_string(),
            system_prompt: Some("rust executor test".to_string()),
            session_context: None,
            available_tools: None,
        }),
        resume_completion_after_compact: false,
    }
}

/// A compaction parent request that declares one tool (#3298).
pub(super) fn compact_request_with_tools(session_id: &str) -> CompactRequest {
    let mut request = compact_request(session_id);
    request
        .parent_request
        .as_mut()
        .expect("the helper builds a parent request")
        .available_tools = Some(vec![one_tool()]);
    request
}

/// One declared tool, so the executor has something to drop for the retry.
pub(super) fn one_tool() -> MCPTool {
    MCPTool {
        name: "mock__tool".to_string(),
        title: None,
        description: "A mock tool.".to_string(),
        input_schema: JSONSchema {
            schema_type: JSONSchemaType::Object {
                properties: Some(IndexMap::new()),
                required: None,
                additional_properties: None,
                property_names: None,
                min_properties: None,
                max_properties: None,
            },
            title: None,
            description: None,
            default: None,
            examples: None,
            enum_values: None,
            const_value: None,
            one_of: None,
        },
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}
