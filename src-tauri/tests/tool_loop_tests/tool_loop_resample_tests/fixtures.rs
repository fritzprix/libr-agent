//! Shared builders and doubles for the tool-loop resample integration tests
//! (#3679), extracted verbatim from the former `tool_loop_resample_tests.rs`
//! root: message/session builders, the preprocess driver, and the cross-test
//! settings guard.

use std::collections::HashMap;
use std::sync::{atomic::AtomicBool, Arc};

use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::llm::{
    preprocess_assistant_tool_calls_for_testing, CircuitBreakerPreprocessResult,
};
use tauri_mcp_agent_lib::agent::state::{AgentSession, PendingEventManager};
use tauri_mcp_agent_lib::agent::types::{ToolCall, ToolCallFunction};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::builtin::ui::UiServer;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{SessionMetadata, SessionStatus};
use tauri_mcp_agent_lib::{init_active_sessions, try_get_active_sessions};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

pub(super) static TEST_GUARD: Mutex<()> = Mutex::const_new(());

pub(super) fn test_message(
    id: &str,
    role: &str,
    tool_calls: Option<Vec<ToolCall>>,
    tool_call_id: Option<&str>,
    metadata: Option<serde_json::Value>,
    text: &str,
    is_error: Option<bool>,
) -> Message {
    let metadata = match (metadata, is_error) {
        (Some(mut value), Some(true)) => {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("toolError".to_string(), serde_json::Value::Bool(true));
            }
            Some(value)
        }
        (None, Some(true)) => Some(serde_json::json!({ "toolError": true })),
        (other, _) => other,
    };

    Message {
        id: id.to_string(),
        session_id: "loop-prevention-resample-session".to_string(),
        role: role.to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls,
        tool_call_id: tool_call_id.map(str::to_string),
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        created_at: 0,
        updated_at: 0,
        source: None,
        error: None,
        metadata,
        usage: None,
        prompt_tokens: None,
    }
}

pub(super) fn test_tool_call(id: &str, name: &str, arguments: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: name.to_string(),
            arguments: arguments.to_string(),
        },
    }
}

pub(super) fn build_session_metadata(session_id: &str) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("tool-loop-resample".to_string()),
        status: SessionStatus::Idle,
        model: "gemini-2.5-pro".to_string(),
        provider: "google".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: now,
        updated_at: now,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Unsafe,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

pub(super) fn build_active_session(session_id: &str, messages: Vec<Message>) -> AgentSession {
    AgentSession {
        metadata: build_session_metadata(session_id),
        is_running: false,
        waiting_for_slot: false,

        provider_llm_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(messages)),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(None)),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
        pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: tauri_mcp_agent_lib::agent::state::new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: tauri_mcp_agent_lib::agent::state::CompactionRuntimeState::new(),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        session_context_epoch: Arc::new(RwLock::new(None)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

pub(super) fn ensure_active_sessions() -> Arc<RwLock<HashMap<String, AgentSession>>> {
    if let Some(existing) = try_get_active_sessions() {
        return existing.clone();
    }

    let sessions = Arc::new(RwLock::new(HashMap::new()));
    init_active_sessions(sessions.clone());
    sessions
}

/// The resume guidance a resume call with these arguments would produce —
/// the exact tool path the GUI button and the E2E control resume drive
/// (#2957 G1.2).
pub(super) fn resume_circuit_break_text(args: &serde_json::Value) -> String {
    let result = UiServer::new()
        .resume_circuit_break(args.clone())
        .expect("resume result");
    result
        .content
        .expect("resume content")
        .into_iter()
        .find_map(|item| match item {
            MCPContent::Text { text } => Some(text),
            _ => None,
        })
        .expect("resume text content")
}

pub(super) async fn run_preprocess(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    history: Vec<Message>,
    current_tool_calls: Vec<ToolCall>,
) -> (CircuitBreakerPreprocessResult, Message) {
    {
        let mut sessions = active_sessions.write().await;
        sessions.insert(
            session_id.to_string(),
            build_active_session(session_id, history),
        );
    }

    let mut assistant_message = test_message(
        "assistant-current",
        "assistant",
        Some(current_tool_calls),
        None,
        None,
        "",
        None,
    );

    let preprocess_result = preprocess_assistant_tool_calls_for_testing(
        active_sessions,
        session_id,
        &mut assistant_message,
    )
    .await;

    (preprocess_result, assistant_message)
}
