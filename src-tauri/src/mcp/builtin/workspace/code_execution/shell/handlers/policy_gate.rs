//! The shell policy block gate, including the unsafe-mode bypass.

use crate::execution_mode::ExecutionMode;
use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::builtin::workspace::WorkspaceServer;
use crate::mcp::types::MCPResult;

use super::super::policy::{evaluate_shell_policy, ShellPolicyAction, ShellPolicyContext};

impl WorkspaceServer {
    fn unsafe_mode_bypasses_shell_policy(&self) -> bool {
        let Some(active_sessions) = crate::state::try_get_active_sessions() else {
            return false;
        };

        // Fail closed if the map is write-locked (e.g. mid set_execution_mode).
        let Ok(active) = active_sessions.try_read() else {
            return false;
        };

        active
            .get(&self.session_id)
            .is_some_and(|session| session.execution_mode() == ExecutionMode::Unsafe)
    }

    pub(crate) fn apply_shell_policy_block(
        &self,
        tool_name: &str,
        command: &str,
        workspace_path: &std::path::Path,
        current_dir: Option<&std::path::Path>,
        environment: Option<&std::collections::HashMap<String, String>>,
    ) -> Option<MCPResult> {
        let decision = evaluate_shell_policy(ShellPolicyContext {
            tool_name,
            command,
            workspace_dir: Some(workspace_path),
            current_dir,
            environment,
            force_approval: false,
        });

        if decision.action != ShellPolicyAction::Block {
            return None;
        }

        if !decision.enforced_in_unsafe && self.unsafe_mode_bypasses_shell_policy() {
            return None;
        }

        if decision.enforced_in_unsafe {
            return Some(
                guided_error(
                    ErrorCategory::PermissionDenied,
                    format!("Shell command blocked by policy: {}", decision.reason),
                    ToolGroup::Workspace,
                )
                .guidance(vec![
                    "Do not retry with another command, copy, link, or sudo: every route to this file is blocked, including in Unsafe mode".to_string(),
                    "Use tool__* tools for MCP servers and agent__* tools for agents; skills go through the skill tools".to_string(),
                ])
                .to_mcp_result(),
            );
        }

        Some(
            guided_error(
                ErrorCategory::PermissionDenied,
                format!("Shell command blocked by policy: {}", decision.reason),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Use workspace file tools for normal file inspection and editing".to_string(),
                "Avoid protected home/system credential locations in shell commands".to_string(),
                "YOLO does not bypass policy blocks; use Unsafe mode only if you intentionally accept the risk"
                    .to_string(),
            ])
            .to_mcp_result(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::registry::ContextRegistry;
    use crate::agent::state::{AgentSession, CompactionRuntimeState, PendingEventManager};
    use crate::agent::ExecutionMode;
    use crate::repositories::{SessionMetadata, SessionStatus};
    use crate::session::SessionManager;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::sync::RwLock;
    use tokio_util::sync::CancellationToken;

    fn build_session_metadata(session_id: &str) -> SessionMetadata {
        let now = chrono::Utc::now().timestamp_millis();
        SessionMetadata {
            id: session_id.to_string(),
            name: Some("Shell Policy Test".to_string()),
            status: SessionStatus::Idle,
            model: "test-model".to_string(),
            provider: "test-provider".to_string(),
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
            workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
        }
    }

    fn build_active_agent_session(metadata: SessionMetadata) -> AgentSession {
        AgentSession {
            metadata,
            is_running: false,
            waiting_for_slot: false,
            provider_llm_permit: None,
            status_transition: Arc::new(RwLock::new(None)),
            transition_lock: Arc::new(tokio::sync::Mutex::new(())),
            cancellation_token: CancellationToken::new(),
            cancel_pending: Arc::new(AtomicBool::new(false)),
            workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pending_execution: None,
            pending_user_prompt: crate::agent::state::new_user_prompt_slot(),
            messages: Arc::new(RwLock::new(Vec::new())),
            cache_initialized: Arc::new(AtomicBool::new(true)),
            last_synced_at: Arc::new(RwLock::new(None)),
            repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
            repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
            reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
            malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
            invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
            pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
            pending_approvals: Arc::new(RwLock::new(HashMap::new())),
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

    async fn register_unsafe_active_session(session_id: &str) {
        let active_sessions = if let Some(existing) = crate::state::try_get_active_sessions() {
            existing.clone()
        } else {
            let sessions = Arc::new(RwLock::new(HashMap::new()));
            crate::state::init_active_sessions(sessions.clone());
            sessions
        };

        active_sessions.write().await.insert(
            session_id.to_string(),
            build_active_agent_session(build_session_metadata(session_id)),
        );
    }

    #[tokio::test]
    async fn unsafe_mode_bypasses_shell_policy_blocks() {
        let temp_dir = tempdir().expect("temp dir");
        let session_id = "workspace-shell-unsafe-bypass";
        register_unsafe_active_session(session_id).await;

        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);
        let workspace_path = temp_dir.path().join(session_id);

        let result = server.apply_shell_policy_block(
            "runShell",
            "cat ~/.ssh/id_rsa",
            &workspace_path,
            None,
            None,
        );

        assert!(
            result.is_none(),
            "unsafe mode should bypass shell policy blocks"
        );
    }

    #[tokio::test]
    async fn unsafe_mode_still_blocks_app_database_access() {
        let temp_dir = tempdir().expect("temp dir");
        let session_id = "workspace-shell-unsafe-app-db";
        register_unsafe_active_session(session_id).await;

        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);
        let workspace_path = temp_dir.path().join(session_id);
        let db = dirs::data_dir()
            .expect("data dir")
            .join("com.fritzprix.libragent")
            .join("libragent_v2.db");

        let result = server.apply_shell_policy_block(
            "runShell",
            // Quoted like a real shell command: macOS data dirs contain a space.
            &format!(
                "sqlite3 '{}' 'select 1'",
                db.display().to_string().replace('\'', "'\\''")
            ),
            &workspace_path,
            None,
            None,
        );

        let text = format!(
            "{:?}",
            result.expect("app database stays blocked in unsafe mode")
        );
        assert!(text.contains("LibrAgent's own database"), "{text}");
    }
}
