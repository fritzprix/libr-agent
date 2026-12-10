use serde_json::Value;

use crate::execution_mode::ExecutionMode;
use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::MCPResult;

use super::super::super::{utils, WorkspaceServer, PERSISTENT_SHELL_TOOL};
use super::super::interactive::interactive_shell::{
    prepend_stored_note, store_as_without_prompt_error,
};
use super::super::validation;
use super::input::ShellInput;
use super::policy::{evaluate_shell_policy, ShellPolicyAction, ShellPolicyContext};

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

    #[cfg(windows)]
    fn validate_windows_shell_syntax(&self, raw_command: &str) -> Option<MCPResult> {
        // Docker sessions run bash/sh inside the container — PowerShell chaining rules do not apply.
        if self.workspace_isolation
            == crate::models::workspace_isolation::WorkspaceIsolationMode::Docker
        {
            return None;
        }

        if !validation::contains_unquoted_andand(raw_command) {
            return None;
        }

        Some(
            guided_error(
                ErrorCategory::InvalidInput,
                "Invalid PowerShell syntax: '&&' is not supported by PowerShell 5.1",
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Use ';' to chain commands in PowerShell".to_string(),
                "Example: cd src; pnpm test".to_string(),
                "If you need conditional execution, use 'if ($LASTEXITCODE -eq 0) { ... }'"
                    .to_string(),
            ])
            .to_mcp_result(),
        )
    }

    #[cfg(not(windows))]
    fn validate_windows_shell_syntax(&self, _raw_command: &str) -> Option<MCPResult> {
        None
    }

    /// Read exactly one of `command` / `script`; `script` is verbatim on both
    /// shells (#3116): bash gets the here-document wrapper, PowerShell is
    /// written byte-for-byte into the isolation layer's `.ps1` file.
    fn parse_run_shell_input<'a>(&self, args: &'a Value) -> Result<ShellInput<'a>, MCPResult> {
        let command = args.get("command").and_then(|v| v.as_str());
        let script = args.get("script").and_then(|v| v.as_str());
        match (command, script) {
            (Some(command), None) => Ok(ShellInput::Command(command)),
            (None, Some(script)) => {
                if script.trim().is_empty() {
                    return Err(missing_param_error("script", ToolGroup::Workspace));
                }
                let max_chars = super::super::super::tools::code_tools::RUN_SHELL_SCRIPT_MAX_CHARS;
                if script.chars().count() > max_chars as usize {
                    return Err(guided_error(
                        ErrorCategory::InvalidInput,
                        format!("script exceeds {max_chars} characters"),
                        ToolGroup::Workspace,
                    )
                    .guidance(validation::write_file_then_shell_guidance())
                    .to_mcp_result());
                }
                Ok(ShellInput::Script(script))
            }
            (Some(_), Some(_)) => Err(guided_error(
                ErrorCategory::InvalidInput,
                "Provide either command or script, not both",
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Use command for a one-line shell command.".to_string(),
                "Use script for multi-line logic, loops, or nested quotes.".to_string(),
            ])
            .to_mcp_result()),
            (None, None) => Err(missing_param_error("command", ToolGroup::Workspace)),
        }
    }

    async fn validate_bash_syntax(&self, raw_command: &str) -> Option<MCPResult> {
        let error = validation::check_bash_syntax(raw_command).await?;
        Some(
            guided_error(
                ErrorCategory::InvalidInput,
                error.summary(),
                ToolGroup::Workspace,
            )
            .guidance(error.guidance())
            .to_mcp_result(),
        )
    }

    fn sync_timeout_exceeded_result(&self, timeout_secs: u64, max_timeout: u64) -> MCPResult {
        let primary_shell = match self.code_tools_profile() {
            super::super::super::tools::CodeToolsProfile::HostWindows => "runPowerShell",
            _ => "runShell",
        };
        let persistent_shell = match self.code_tools_profile() {
            super::super::super::tools::CodeToolsProfile::HostWindows => {
                "runInPersistentPowerShell"
            }
            _ => "runInPersistentShell",
        };

        guided_error(
            ErrorCategory::InvalidInput,
            format!(
                "Timeout ({} seconds) exceeds the sync execution limit ({} seconds)",
                timeout_secs, max_timeout
            ),
            ToolGroup::Workspace,
        )
        .guidance(vec![
            format!(
                "Use {} for commands longer than {} seconds",
                "spawnProcess", max_timeout
            ),
            "Background processes do not block the active agent workflow".to_string(),
            format!(
                "{} and {} stay bounded because they run synchronously",
                primary_shell, persistent_shell
            ),
        ])
        .to_mcp_result()
    }

    pub async fn handle_execute_shell(
        &self,
        args: Value,
        session_id: &str,
        tool_name: &str,
    ) -> Result<MCPResult, String> {
        let raw_command = match args.get("command").and_then(|v| v.as_str()) {
            Some(cmd) => cmd,
            None => {
                return Ok(missing_param_error("command", ToolGroup::Workspace));
            }
        };

        if let Some(result) = self.validate_windows_shell_syntax(raw_command) {
            return Ok(result);
        }
        if let Some(result) = self.validate_bash_syntax(raw_command).await {
            return Ok(result);
        }

        let workspace_path = self
            .session_manager
            .get_session_workspace_dir_by_id(session_id);
        let current_dir = self
            .shell_manager
            .get_shell_cwd(session_id)
            .await
            .map(std::path::PathBuf::from);
        if let Some(result) = self.apply_shell_policy_block(
            tool_name,
            raw_command,
            &workspace_path,
            current_dir.as_deref(),
            None,
        ) {
            return Ok(result);
        }

        let require_input =
            match read_bool_arg(&args, "requireUserInput", false, ToolGroup::Workspace) {
                Ok(arg) => arg,
                Err(result) => return Ok(result),
            };

        if !require_input.value {
            if let Some(result) = store_as_without_prompt_error(&args) {
                return Ok(require_input.annotate(result));
            }
        }

        // If user input is required, suspend the same synchronous tool call until the UI submits it.
        if require_input.value {
            return self
                .handle_interactive_shell(raw_command, &args, session_id, tool_name)
                .await
                .map(|result| require_input.annotate(result));
        }

        // Sync mode: persistent shell execution
        let requested_timeout = args.get("timeout").and_then(|v| v.as_u64());
        let timeout_secs = match utils::resolve_sync_timeout(requested_timeout) {
            Ok(timeout) => timeout,
            Err(max_timeout) => {
                let attempted_timeout =
                    requested_timeout.unwrap_or_else(utils::default_sync_execution_timeout);
                return Ok(require_input
                    .annotate(self.sync_timeout_exceeded_result(attempted_timeout, max_timeout)));
            }
        };

        // Execute with persistent shell (state preservation)
        self.execute_shell_persistent(raw_command, tool_name, timeout_secs, session_id)
            .await
            .map(|result| require_input.annotate(result))
    }

    /// Handle primary isolated shell execution (new tool)
    pub async fn handle_run_shell(
        &self,
        args: Value,
        session_id: &str,
        tool_name: &str,
    ) -> Result<MCPResult, String> {
        let input = match self.parse_run_shell_input(&args) {
            Ok(input) => input,
            Err(result) => return Ok(result),
        };
        let raw_command = input.text();

        let require_input =
            match read_bool_arg(&args, "requireUserInput", false, ToolGroup::Workspace) {
                Ok(arg) => arg,
                Err(result) => return Ok(result),
            };
        if !require_input.value {
            if let Some(result) = store_as_without_prompt_error(&args) {
                return Ok(require_input.annotate(result));
            }
        }

        let run_as_root = crate::services::as_root_requested(&args);
        if run_as_root {
            if let Some(blocker) = utils::root_exec_blocker(session_id).await {
                return Ok(utils::root_exec_unavailable_result(blocker));
            }
        }

        if matches!(input, ShellInput::Command(_)) {
            if let Some(result) = self.validate_windows_shell_syntax(raw_command) {
                return Ok(result);
            }
        }
        if let Some(result) = self.validate_bash_syntax(raw_command).await {
            return Ok(result);
        }

        // Check for interactive patterns but allow execution (removed blocking heuristic)
        if validation::is_likely_interactive_command(raw_command) {
            tracing::debug!("Command matches interactive patterns but execution is allowed");
        }

        // Parse optional environment variables
        let mut env_vars: std::collections::HashMap<String, String> = args
            .get("env")
            .and_then(|v| v.as_object())
            .map(|obj| {
                obj.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or("").to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let workspace_path = self
            .session_manager
            .get_session_workspace_dir_by_id(session_id);

        // Get timeout (use default if not specified)
        let requested_timeout = args.get("timeout").and_then(|v| v.as_u64());
        let timeout_secs = match utils::resolve_sync_timeout(requested_timeout) {
            Ok(timeout) => timeout,
            Err(max_timeout) => {
                let attempted_timeout =
                    requested_timeout.unwrap_or_else(utils::default_sync_execution_timeout);
                return Ok(self.sync_timeout_exceeded_result(attempted_timeout, max_timeout));
            }
        };

        let requested_cwd = args.get("cwd").and_then(|v| v.as_str());
        let (is_docker, docker_root) = utils::session_docker_root(session_id).await;
        let cwd_result = if is_docker {
            utils::resolve_docker_shell_cwd(&docker_root, requested_cwd)
        } else {
            utils::resolve_isolated_shell_cwd(
                &workspace_path,
                requested_cwd,
                crate::models::system_settings::SystemSettings::load_global()
                    .await
                    .allow_linked_worktrees,
            )
        };
        let working_directory = match cwd_result {
            Ok(cwd) => cwd,
            Err(message) => {
                return Ok(guided_error(
                    ErrorCategory::InvalidInput,
                    message,
                    ToolGroup::Workspace,
                )
                .guidance(vec![
                    "Pass cwd as a path under the session workspace (relative or absolute)."
                        .to_string(),
                    "Create the directory first with workspace__createDirectory if needed."
                        .to_string(),
                ])
                .to_mcp_result());
            }
        };

        // Policy after cwd resolve so relative path checks use the real working dir.
        if let Some(result) = self.apply_shell_policy_block(
            tool_name,
            raw_command,
            &workspace_path,
            working_directory.as_deref().filter(|_| !is_docker),
            Some(&env_vars),
        ) {
            return Ok(result);
        }

        // #2946: temp files belong to the session, not to the shared OS temp dir.
        utils::add_session_temp_env(session_id, is_docker, &mut env_vars);

        // Ask only after every other check passed, so a rejected call opens no prompt.
        let stored_name = if require_input.value {
            match self
                .prompt_and_store_secret(raw_command, &args, session_id)
                .await
            {
                Ok(name) => Some(name),
                Err(result) => return Ok(require_input.annotate(result)),
            }
        } else {
            None
        };

        // Execute with configured isolation level (workspace root unless cwd is set)
        let isolation_level = utils::get_shell_isolation_level().await;
        let mut result = self
            .execute_shell_with_isolation(
                input,
                tool_name,
                isolation_level,
                timeout_secs,
                session_id,
                env_vars,
                working_directory,
                run_as_root,
            )
            .await;
        if utils::is_session_docker_isolated(session_id).await {
            install_skill_outbox(workspace_path).await;
        }
        if let (Ok(result), Some(name)) = (result.as_mut(), stored_name.as_deref()) {
            prepend_stored_note(result, name, tool_name);
        }
        result.map(|result| require_input.annotate(result))
    }

    /// Handle async shell execution (separate tool)
    pub async fn handle_spawn_process(
        &self,
        args: Value,
        session_id: &str,
    ) -> Result<MCPResult, String> {
        let raw_command = match args.get("command").and_then(|v| v.as_str()) {
            Some(cmd) => cmd,
            None => {
                return Ok(missing_param_error("command", ToolGroup::Workspace));
            }
        };

        if let Some(result) = self.validate_windows_shell_syntax(raw_command) {
            return Ok(result);
        }

        // Async mode does not support interactive input
        let require_input =
            match read_bool_arg(&args, "requireUserInput", false, ToolGroup::Workspace) {
                Ok(arg) => arg,
                Err(result) => return Ok(result),
            };

        if require_input.value {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                "Background processes cannot prompt for interactive input".to_string(),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                format!(
                    "Use {} (sync mode) for commands requiring user input",
                    PERSISTENT_SHELL_TOOL
                ),
                format!(
                    "{} supports requireUserInput with storeAs for passwords and tokens",
                    PERSISTENT_SHELL_TOOL
                ),
                "Async processes run in the background without user interaction".to_string(),
            ])
            .to_mcp_result());
        }

        // Async mode does not support interactive input validation (heuristic removed)
        if validation::is_likely_interactive_command(raw_command) {
            tracing::warn!("Async command likely interactive (execution allowed)");
        }

        // Policy + cwd resolve live in execute_shell_async (cwd must be known first).
        self.execute_shell_async(raw_command, &args, session_id)
            .await
            .map(|result| require_input.annotate(result))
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

/// Installs skills that `skill.py deploy` staged in the workspace outbox (Docker sessions).
async fn install_skill_outbox(workspace_path: std::path::PathBuf) {
    let outcomes = tokio::task::spawn_blocking(move || {
        crate::services::skill_service::install_outbox(&workspace_path)
    })
    .await
    .unwrap_or_default();
    for (name, outcome) in outcomes {
        match outcome {
            Ok(()) => tracing::info!("Installed staged user skill '{name}' from the Docker outbox"),
            Err(reason) => tracing::warn!("Rejected staged user skill '{name}': {reason}"),
        }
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
        }
    }

    fn build_active_agent_session(metadata: SessionMetadata) -> AgentSession {
        AgentSession {
            metadata,
            is_running: false,
            active_permit: None,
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
            last_session_context_snapshot: Arc::new(RwLock::new(None)),
            session_context_turns_since_force_fresh: Arc::new(RwLock::new(0)),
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

    /// A `script`-only `runPowerShell` call must reach the shell policy (#3116):
    /// the policy reads the script text before the dialect wrapper is built, so
    /// a sensitive path inside a script is blocked exactly like in `command`.
    #[tokio::test]
    async fn script_only_powershell_call_is_evaluated_by_shell_policy() {
        let temp_dir = tempdir().expect("temp dir");
        let session_id = "workspace-shell-script-policy";
        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);

        let result = server
            .handle_run_shell(
                serde_json::json!({ "script": "Get-Content ~/.ssh/id_rsa\n" }),
                session_id,
                "runPowerShell",
            )
            .await
            .expect("guided result");
        let text = format!("{result:?}");
        assert!(
            text.contains("blocked by policy"),
            "a script-only call must be checked by the shell policy: {text}"
        );
    }

    /// `asRoot` values that are not exactly `false`; each one must take the root path.
    fn non_false_as_root_values() -> [serde_json::Value; 4] {
        [
            serde_json::json!(true),
            serde_json::json!("true"),
            serde_json::json!(1),
            serde_json::json!("yes"),
        ]
    }

    #[tokio::test]
    async fn as_root_is_rejected_outside_a_managed_session_container() {
        let temp_dir = tempdir().expect("temp dir");
        let session_id = "workspace-shell-as-root-host";
        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);

        for as_root in non_false_as_root_values() {
            let result = server
                .handle_run_shell(
                    serde_json::json!({ "command": "id -u > uid.txt", "asRoot": as_root }),
                    session_id,
                    "runShell",
                )
                .await
                .expect("guided result");

            let text = format!("{result:?}");
            assert!(
                text.contains(crate::services::RootExecBlocker::HostSession.message()),
                "asRoot={as_root}: {text}"
            );
        }
        assert!(!temp_dir.path().join(session_id).join("uid.txt").exists());
    }

    #[test]
    fn as_root_is_rejected_for_an_attached_container() {
        use crate::models::workspace_isolation::{DockerWorkspaceConfig, WorkspaceIsolationMode};

        let session = SessionMetadata {
            workspace_isolation: WorkspaceIsolationMode::Docker,
            docker_config: Some(DockerWorkspaceConfig {
                attach_container: Some("someone-elses-container".to_string()),
                ..DockerWorkspaceConfig::default()
            }),
            ..SessionMetadata::test_fixture("workspace-shell-as-root-attach")
        };

        for as_root in non_false_as_root_values() {
            let args = serde_json::json!({ "command": "id -u", "asRoot": as_root });
            assert!(
                crate::services::as_root_requested(&args),
                "asRoot={as_root}"
            );
            let blocker = utils::root_exec_blocker_for(Some(&session))
                .expect("an attached container must refuse asRoot");
            let text = format!("{:?}", utils::root_exec_unavailable_result(blocker));
            assert!(
                text.contains(crate::services::RootExecBlocker::AttachedContainer.message()),
                "asRoot={as_root}: {text}"
            );
        }
    }

    fn test_server(session_id: &str) -> (tempfile::TempDir, WorkspaceServer) {
        let temp_dir = tempdir().expect("temp dir");
        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);
        (temp_dir, server)
    }

    #[tokio::test]
    async fn run_shell_rejects_a_bad_store_as_before_running_the_command() {
        let session_id = "workspace-run-shell-store-as-guards";
        let (temp_dir, server) = test_server(session_id);

        let cases = [
            (
                serde_json::json!({ "command": "echo hi > ran.txt", "requireUserInput": true }),
                "requireUserInput needs storeAs",
            ),
            (
                serde_json::json!({ "command": "echo hi > ran.txt", "requireUserInput": true, "storeAs": "PATH" }),
                "is reserved",
            ),
            (
                serde_json::json!({ "command": "echo hi > ran.txt", "requireUserInput": true, "storeAs": "lower_case" }),
                "is not valid",
            ),
            (
                serde_json::json!({ "command": "echo hi > ran.txt", "storeAs": "API_TOKEN" }),
                "storeAs needs requireUserInput=true",
            ),
        ];
        for (args, expected) in cases {
            let result = server
                .handle_run_shell(args, session_id, "runShell")
                .await
                .expect("guided result");
            assert_eq!(result.is_error, Some(true));
            let text = format!("{result:?}");
            assert!(text.contains(expected), "{text}");
        }
        assert!(!temp_dir.path().join(session_id).join("ran.txt").exists());
        assert!(server
            .shell_manager
            .session_secrets(session_id)
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn shell_tools_other_than_run_shell_refuse_as_root() {
        let temp_dir = tempdir().expect("temp dir");
        let session_id = "workspace-shell-as-root-other-tools";
        let session_manager = Arc::new(
            SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
                .expect("session manager"),
        );
        let server = WorkspaceServer::new(session_id.to_string(), session_manager);

        for tool in ["spawnProcess", "runInPersistentShell"] {
            for as_root in non_false_as_root_values() {
                let result = server
                    .call_tool(
                        tool,
                        serde_json::json!({ "command": "id -u > uid.txt", "asRoot": as_root }),
                        Some(session_id.to_string()),
                    )
                    .await
                    .expect("guided result");
                let text = format!("{result:?}");
                assert!(
                    text.contains("only workspace__runShell accepts asRoot"),
                    "{tool} asRoot={as_root}: {text}"
                );
            }
        }
        assert!(!temp_dir.path().join(session_id).join("uid.txt").exists());
    }
}
