use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionKind, CompactionPhase, CompactionRuntimeState, InFlightCompaction,
    PendingEventManager,
};
use tauri_mcp_agent_lib::agent::workflow::reset_session_execution_state;
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::repositories::{SessionMetadata, SessionStatus};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Workflow restart test".to_string()),
        status,
        model: "gpt-5.4".to_string(),
        provider: "openai".to_string(),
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
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
    }
}

fn build_agent_session(metadata: SessionMetadata) -> AgentSession {
    AgentSession {
        metadata,
        is_running: true,
        active_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(Vec::new())),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(Some(SystemTime::now()))),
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
        last_session_context_snapshot: Arc::new(RwLock::new(None)),
        session_context_turns_since_force_fresh: Arc::new(RwLock::new(0)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

#[tokio::test]
async fn reset_session_execution_state_clears_cancel_poison_and_stale_compaction_flags() {
    let metadata = build_session_metadata("session-reset-1", SessionStatus::Paused);
    let mut session = build_agent_session(metadata);

    session.cancel_pending.store(true, Ordering::SeqCst);
    session.cancellation_token.cancel();
    session.compaction = CompactionRuntimeState::with_test_state(
        CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail-before-reset".to_string()),
            started_at_ms: 1234,
        }),
        Some("tail-before-reset".to_string()),
    );

    reset_session_execution_state(&mut session).await;
    let snapshot = session.compaction.snapshot().await;

    assert!(!session.cancel_pending.load(Ordering::SeqCst));
    assert!(!session.cancellation_token.is_cancelled());
    assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    assert_eq!(
        snapshot.last_compacted_tail_id,
        Some("tail-before-reset".to_string())
    );
}

#[tokio::test]
async fn reset_session_execution_state_replaces_cancelled_token_with_fresh_instance() {
    let metadata = build_session_metadata("session-reset-2", SessionStatus::Paused);
    let mut session = build_agent_session(metadata);
    let poisoned_token = session.cancellation_token.clone();
    poisoned_token.cancel();

    reset_session_execution_state(&mut session).await;

    assert!(poisoned_token.is_cancelled());
    assert!(!session.cancellation_token.is_cancelled());
}
