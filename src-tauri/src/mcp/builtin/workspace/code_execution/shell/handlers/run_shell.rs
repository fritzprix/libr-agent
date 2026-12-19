//! The isolated `runShell`/`runPowerShell` entry handler.

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::builtin::workspace::code_execution::validation;
use crate::mcp::builtin::workspace::{utils, WorkspaceServer};
use crate::mcp::types::MCPResult;

use super::super::super::interactive::interactive_shell::{
    prepend_stored_note, store_as_without_prompt_error,
};
use super::super::input::ShellInput;

impl WorkspaceServer {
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
    use crate::session::SessionManager;
    use std::sync::Arc;
    use tempfile::tempdir;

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
        use crate::repositories::SessionMetadata;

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
