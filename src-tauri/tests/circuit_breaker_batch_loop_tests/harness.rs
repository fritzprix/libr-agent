// Shared imports, session builders, and cross-part wait-batch helpers
// for the circuit_breaker_batch_loop_tests parts (#3444).
pub use crate::circuit_breaker_fixtures::{mixed_batch, test_message, test_tool_call};
pub use std::collections::HashMap;
pub use std::sync::{atomic::AtomicBool, Arc};
pub use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
pub use tauri_mcp_agent_lib::agent::llm::circuit_breaker::{
    batch_fingerprint, evaluate_batch_circuit_breaker, find_intra_batch_duplicates,
    normalize_tool_arguments, CircuitBreakerAction, WaitPreventionSettings,
    TRUNCATED_OR_MALFORMED_ARGS_SIGNATURE,
};
pub use tauri_mcp_agent_lib::agent::llm::natural_recovery::{
    build_loop_prevention_guidance, LoopPreventionKind, LoopPreventionShortCircuit,
};
pub use tauri_mcp_agent_lib::agent::llm::preprocess_assistant_tool_calls_for_testing;
pub use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionRuntimeState, PendingEventManager,
};
pub use tauri_mcp_agent_lib::agent::types::ToolCall;
pub use tauri_mcp_agent_lib::agent::ExecutionMode;
pub use tauri_mcp_agent_lib::models::chat::Message;
pub use tauri_mcp_agent_lib::repositories::{SessionMetadata, SessionStatus};
pub use tauri_mcp_agent_lib::{init_active_sessions, try_get_active_sessions};
pub use tokio::sync::{Mutex, RwLock};
pub use tokio_util::sync::CancellationToken;

pub fn build_session_metadata(session_id: &str) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("batch-loop".to_string()),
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

pub fn build_active_session(session_id: &str, messages: Vec<Message>) -> AgentSession {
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
        compaction: CompactionRuntimeState::new(),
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

pub fn ensure_active_sessions() -> Arc<RwLock<HashMap<String, AgentSession>>> {
    if let Some(existing) = try_get_active_sessions() {
        return existing.clone();
    }

    let sessions = Arc::new(RwLock::new(HashMap::new()));
    init_active_sessions(sessions.clone());
    sessions
}

pub fn current_wait_batch(suffix: &str) -> Vec<ToolCall> {
    vec![
        test_tool_call(
            &format!("tc-cur{suffix}a"),
            "workspace__waitForProcess",
            r#"{"processId":"proc-1","timeout":10}"#,
        ),
        test_tool_call(
            &format!("tc-cur{suffix}b"),
            "agent__checkSession",
            r#"{"sessionId":"s-1"}"#,
        ),
    ]
}

// ---- Duration-mix overall cap for batches (#2610 G3.1) ----

/// `count` identical 2-call batches whose first (wait) member alternates
/// duration: batch `i` (oldest first) is slow when `slow(i)`.
pub fn duration_mix_batch_history(count: usize, slow: impl Fn(usize) -> bool) -> Vec<Message> {
    let mut messages = Vec::new();
    for i in 0..count {
        let id_a = format!("tc-mix-{i}a");
        let id_b = format!("tc-mix-{i}b");
        let duration = if slow(i) { 12_000 } else { 50 };
        messages.push(test_message(
            &format!("assistant-mix-{i}"),
            "assistant",
            Some(vec![
                test_tool_call(
                    &id_a,
                    "workspace__waitForProcess",
                    r#"{"processId":"proc-1","timeout":10}"#,
                ),
                test_tool_call(&id_b, "agent__checkSession", r#"{"sessionId":"s-1"}"#),
            ]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-mix-{i}a"),
            "tool",
            None,
            Some(&id_a),
            Some(serde_json::json!({ "executionDurationMs": duration })),
            "Process proc-1: running",
            Some(false),
        ));
        messages.push(test_message(
            &format!("tool-mix-{i}b"),
            "tool",
            None,
            Some(&id_b),
            None,
            "Session s-1: running",
            Some(false),
        ));
    }
    messages
}
