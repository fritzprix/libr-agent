//! Input parsing and pre-execution validation for shell tools.

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::builtin::workspace::code_execution::validation;
use crate::mcp::builtin::workspace::WorkspaceServer;
use crate::mcp::types::MCPResult;

use super::super::input::ShellInput;

impl WorkspaceServer {
    #[cfg(windows)]
    pub(super) fn validate_windows_shell_syntax(&self, raw_command: &str) -> Option<MCPResult> {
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
    pub(super) fn validate_windows_shell_syntax(&self, _raw_command: &str) -> Option<MCPResult> {
        None
    }

    /// Read exactly one of `command` / `script`; `script` is verbatim on both
    /// shells (#3116): bash gets the here-document wrapper, PowerShell is
    /// written byte-for-byte into the isolation layer's `.ps1` file.
    pub(super) fn parse_run_shell_input<'a>(
        &self,
        args: &'a Value,
    ) -> Result<ShellInput<'a>, MCPResult> {
        let command = args.get("command").and_then(|v| v.as_str());
        let script = args.get("script").and_then(|v| v.as_str());
        match (command, script) {
            (Some(command), None) => Ok(ShellInput::Command(command)),
            (None, Some(script)) => {
                if script.trim().is_empty() {
                    return Err(missing_param_error("script", ToolGroup::Workspace));
                }
                let max_chars =
                    crate::mcp::builtin::workspace::tools::code_tools::RUN_SHELL_SCRIPT_MAX_CHARS;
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

    pub(super) async fn validate_bash_syntax(&self, raw_command: &str) -> Option<MCPResult> {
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

    pub(super) fn sync_timeout_exceeded_result(
        &self,
        timeout_secs: u64,
        max_timeout: u64,
    ) -> MCPResult {
        let primary_shell = match self.code_tools_profile() {
            crate::mcp::builtin::workspace::tools::CodeToolsProfile::HostWindows => "runPowerShell",
            _ => "runShell",
        };
        let persistent_shell = match self.code_tools_profile() {
            crate::mcp::builtin::workspace::tools::CodeToolsProfile::HostWindows => {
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
}
