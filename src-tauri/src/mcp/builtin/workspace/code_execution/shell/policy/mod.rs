mod inspect;
mod path_expand;
mod tokenize;

use std::collections::HashMap;
use std::path::Path;

use super::super::validation;
use inspect::{detect_destructive_command, detect_dynamic_shell_evaluation, inspect_command_paths};

const COMMAND_PREVIEW_LIMIT: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellPolicyAction {
    Allow,
    RequireApproval,
    RequireHardApproval,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellPolicyDecision {
    pub action: ShellPolicyAction,
    /// Block that Unsafe mode does not bypass (LibrAgent's own database).
    pub enforced_in_unsafe: bool,
    pub reason: String,
    pub description: String,
    pub input_preview: String,
}

pub struct ShellPolicyContext<'a> {
    pub tool_name: &'a str,
    pub command: &'a str,
    pub workspace_dir: Option<&'a Path>,
    pub current_dir: Option<&'a Path>,
    pub environment: Option<&'a HashMap<String, String>>,
    pub force_approval: bool,
}

pub fn is_shell_tool_name(tool_name: &str) -> bool {
    let normalized = tool_name.rsplit("__").next().unwrap_or(tool_name);
    matches!(
        normalized,
        "runShell"
            | "runInPersistentShell"
            | "spawnProcess"
            | "runPowerShell"
            | "runInPersistentPowerShell"
            | "runCmd"
            | "runInPersistentCmd"
    )
}

pub fn evaluate_shell_policy(context: ShellPolicyContext<'_>) -> ShellPolicyDecision {
    let preview = build_command_preview(context.command);

    if let Some(reason) = detect_dynamic_shell_evaluation(context.command) {
        return ShellPolicyDecision {
            action: ShellPolicyAction::RequireHardApproval,
            enforced_in_unsafe: false,
            description: format!(
                "The agent requested hard approval to run tool {}. Risk summary: {}.",
                context.tool_name, reason
            ),
            input_preview: preview,
            reason,
        };
    }

    let path_inspection = inspect_command_paths(
        context.command,
        context.workspace_dir,
        context.current_dir,
        context.environment,
    );

    if let Some(reason) = path_inspection.blocked_reason {
        return ShellPolicyDecision {
            action: ShellPolicyAction::Block,
            enforced_in_unsafe: path_inspection.blocked_is_app_database,
            description: format!(
                "Blocked {} because it targets a protected location",
                context.tool_name
            ),
            input_preview: preview,
            reason,
        };
    }

    if let Some(reason) = detect_destructive_command(context.command) {
        return ShellPolicyDecision {
            action: ShellPolicyAction::Block,
            enforced_in_unsafe: false,
            description: format!(
                "Blocked {} because it matches a hard shell safety rule",
                context.tool_name
            ),
            input_preview: preview,
            reason,
        };
    }

    let mut reasons = path_inspection.approval_reasons;
    if context.force_approval {
        reasons.push("shell command execution requires approval by policy".to_string());
    }
    if validation::detect_privilege_escalation(context.command) {
        reasons.push("command requests privilege escalation".to_string());
    }
    if validation::is_likely_interactive_command(context.command) {
        reasons.push("command may wait for interactive input".to_string());
    }

    if reasons.is_empty() {
        ShellPolicyDecision {
            action: ShellPolicyAction::Allow,
            enforced_in_unsafe: false,
            description: format!("Allow {}", context.tool_name),
            input_preview: preview,
            reason: "shell command allowed".to_string(),
        }
    } else {
        let reason = reasons.join("; ");
        ShellPolicyDecision {
            action: ShellPolicyAction::RequireApproval,
            enforced_in_unsafe: false,
            description: format!(
                "The agent requested approval to run tool {}. Risk summary: {}.",
                context.tool_name, reason
            ),
            input_preview: preview,
            reason,
        }
    }
}

fn build_command_preview(command: &str) -> String {
    let trimmed = command.trim();
    let chars = trimmed.chars().collect::<Vec<_>>();
    if chars.len() <= COMMAND_PREVIEW_LIMIT {
        return trimmed.to_string();
    }

    let head_len = 140usize;
    let tail_len = 40usize;
    let head = chars.iter().take(head_len).collect::<String>();
    let tail = chars
        .iter()
        .rev()
        .take(tail_len)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<String>();

    format!("{head} … {tail}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn evaluate(command: &str, force_approval: bool) -> ShellPolicyDecision {
        let workspace = tempdir().expect("temp dir");
        evaluate_shell_policy(ShellPolicyContext {
            tool_name: "runShell",
            command,
            workspace_dir: Some(workspace.path()),
            current_dir: None,
            environment: None,
            force_approval,
        })
    }

    #[test]
    fn special_status_parameter_does_not_trigger_hard_approval() {
        for command in ["echo $?", "cmd; echo \"exit=$?\""] {
            assert_eq!(
                evaluate(command, false).action,
                ShellPolicyAction::Allow,
                "{command} should not require hard approval when force_approval is false"
            );
            assert_eq!(
                evaluate(command, true).action,
                ShellPolicyAction::RequireApproval,
                "{command} should follow normal approval flow when force_approval is true"
            );
        }
    }

    #[test]
    fn non_sensitive_globs_and_unset_variables_follow_normal_approval_flow() {
        for command in ["ls *.rs", "rm -rf $UNSET/x"] {
            assert_eq!(
                evaluate(command, false).action,
                ShellPolicyAction::Allow,
                "{command} should allow when force_approval is false"
            );
            assert_eq!(
                evaluate(command, true).action,
                ShellPolicyAction::RequireApproval,
                "{command} should require normal approval when force_approval is true"
            );
        }
    }

    #[test]
    fn dynamic_shell_evaluation_still_requires_hard_approval() {
        for command in ["cat $(echo x)", "echo `uname -a`", "eval x"] {
            let decision = evaluate(command, false);
            assert_eq!(
                decision.action,
                ShellPolicyAction::RequireHardApproval,
                "{command} should still require hard approval"
            );
        }
    }

    #[test]
    fn literal_destructive_commands_are_still_blocked() {
        for command in ["rm -rf ~", "rm -rf /"] {
            let decision = evaluate(command, false);
            assert_eq!(
                decision.action,
                ShellPolicyAction::Block,
                "{command} should still be blocked"
            );
        }
    }

    #[test]
    fn protected_paths_are_blocked_in_direct_and_flag_value_forms() {
        for command in [
            "cat ~/.ssh/authorized_keys",
            "cat --output=~/.ssh/authorized_keys",
            "rsync --files-from=~/.ssh/known_hosts . /tmp",
            "dd if=/dev/zero of=~/.bashrc",
        ] {
            let decision = evaluate(command, false);
            assert_eq!(
                decision.action,
                ShellPolicyAction::Block,
                "{command} should block a protected path"
            );
        }
    }

    #[test]
    fn flag_value_plain_paths_stay_allowed() {
        for command in ["git log --format=%H", "grep --include=*.rs pattern ."] {
            assert_eq!(
                evaluate(command, false).action,
                ShellPolicyAction::Allow,
                "{command} should stay allowed"
            );
        }
    }
}
