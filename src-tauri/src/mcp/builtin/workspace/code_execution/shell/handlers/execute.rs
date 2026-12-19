//! The persistent and async shell entry handlers.

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::builtin::workspace::code_execution::validation;
use crate::mcp::builtin::workspace::{utils, WorkspaceServer, PERSISTENT_SHELL_TOOL};
use crate::mcp::types::MCPResult;

use super::super::super::interactive::interactive_shell::store_as_without_prompt_error;

impl WorkspaceServer {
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
}
