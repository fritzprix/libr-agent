//! Tool execution policy: decides whether a tool call runs, needs a standard or hard approval,
//! runs as root in a managed container, or is blocked.

mod channel;
mod config;
mod mcp_server;

#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashMap;
use std::time::Duration;

use crate::agent::state::PendingApprovalKind;
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::mcp::builtin::workspace::code_execution::shell::policy::{
    evaluate_shell_policy, is_shell_tool_name, ShellPolicyAction, ShellPolicyContext,
};
use crate::services::as_root_requested;

use config::{
    get_tool_approvals_config, requires_approval_by_config, requires_hard_approval_by_config,
};
use mcp_server::{
    invalid_mcp_server_transport, is_catalog_preset_install, is_mcp_server_mutation,
    masked_mcp_server_arguments, mcp_server_transport_summary,
};

pub use channel::{
    build_channel_permission_description, build_channel_permission_input_preview,
    find_pending_approval_tool_call_id, generate_channel_permission_request_id,
    parse_channel_permission_behavior,
};
pub use config::ToolApprovalsConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolExecutionPolicyDecision {
    Allow,
    RequireApproval(ToolApprovalRequest),
    RequireHardApproval(ToolApprovalRequest),
    /// A root command that needs at most a standard approval without root. Runs without approval
    /// in a LibrAgent-managed container, in every execution mode; refused before execution
    /// elsewhere (see [`root_execution_refusal`]). A root command that needs a hard approval or is
    /// blocked keeps that decision instead.
    RunAsRoot,
    Block(BlockedToolExecution),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolApprovalRequest {
    pub description: String,
    pub input_preview: String,
    /// Display-safe arguments for the approval card when the raw arguments may
    /// carry secrets (#2968). None keeps the raw arguments.
    pub masked_arguments: Option<String>,
    /// Enforced by code, not by `tool_approvals.json`: no execution mode
    /// (Normal, YOLO, or Full Auto) may skip this card (#3523).
    pub enforced_in_unsafe: bool,
    /// How long the card waits for the user before the agent continues without
    /// the call. `None` waits until the user answers or the channel closes.
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedToolExecution {
    pub message: String,
    /// Block that Unsafe mode does not bypass.
    pub enforced_in_unsafe: bool,
}

pub fn approval_request_for_runtime(
    decision: &ToolExecutionPolicyDecision,
    yolo_enabled: bool,
    unsafe_enabled: bool,
) -> Option<&ToolApprovalRequest> {
    match decision {
        // A code-enforced card outlives every mode: Full Auto (`Unsafe`) is the
        // only place where it would otherwise disappear (#3523).
        ToolExecutionPolicyDecision::RequireHardApproval(request) => {
            (!unsafe_enabled || request.enforced_in_unsafe).then_some(request)
        }
        ToolExecutionPolicyDecision::RequireApproval(request) => {
            (!yolo_enabled && !unsafe_enabled).then_some(request)
        }
        _ => None,
    }
}

pub fn blocked_execution_for_runtime(
    decision: &ToolExecutionPolicyDecision,
    unsafe_enabled: bool,
) -> Option<&BlockedToolExecution> {
    match decision {
        ToolExecutionPolicyDecision::Block(blocked)
            if !unsafe_enabled || blocked.enforced_in_unsafe =>
        {
            Some(blocked)
        }
        _ => None,
    }
}

pub fn pending_approval_is_auto_approvable_in_yolo(approval_kind: PendingApprovalKind) -> bool {
    matches!(approval_kind, PendingApprovalKind::Standard)
}

/// True for a `runShell` call that asks to run as root (see [`as_root_requested`]).
pub fn requests_root_execution(tool_name: &str, args: &serde_json::Value) -> bool {
    tool_name.rsplit("__").next() == Some("runShell") && as_root_requested(args)
}

/// Error for an entry point that runs tools without an approval card (the MCP endpoint and
/// direct builtin calls): a root command needs the user's approval in the app.
pub const ROOT_EXECUTION_NEEDS_APPROVAL: &str =
    "runShell with asRoot needs the user's approval in a LibrAgent agent session; this entry point cannot ask for it";

/// Tools that always ask the user, in every execution mode, whatever
/// `tool_approvals.json` says (#3523). A user config can add approvals; it can
/// never take one of these away, and neither can Full Auto.
const UNCONDITIONAL_APPROVAL_TOOLS: &[&str] = &["tool__selectTools"];

/// The spelling of a builtin tool call that the policy checks must match on (#3640).
///
/// Routing resolves the server part of a `server__tool` name with
/// [`BuiltinServiceId::from_alias`] and dispatches under the canonical id, so a call
/// spelled `TOOL__selectTools`, `" tool__selectTools"`, or with an alias server part
/// still reaches the same builtin tool. Approval checks compare the canonical name,
/// or those spellings skip a requirement. The tool part and external server names
/// (exact key lookups) are left unchanged.
fn canonical_tool_name(tool_name: &str) -> Cow<'_, str> {
    let Some((server, tool)) = tool_name.split_once("__") else {
        return Cow::Borrowed(tool_name);
    };
    match BuiltinServiceId::from_alias(server) {
        Some(id) => Cow::Owned(format!("{}__{}", id.name(), tool)),
        None => Cow::Borrowed(tool_name),
    }
}

/// How long a code-enforced card waits for the user. The agent then continues
/// with the tools it already has instead of stalling on a dialog nobody answered.
pub const UNCONDITIONAL_APPROVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// Does `tool_name` need the user's confirmation by code alone?
pub fn requires_unconditional_approval(tool_name: &str) -> bool {
    let canonical = canonical_tool_name(tool_name);
    UNCONDITIONAL_APPROVAL_TOOLS.contains(&canonical.as_ref())
}

/// Error for an entry point that runs tools without an approval card: a code-enforced tool
/// needs the user's answer, which these entry points cannot collect.
pub const UNCONDITIONAL_APPROVAL_NEEDS_APPROVAL: &str =
    "this tool always needs the user's approval in a LibrAgent agent session; this entry point cannot ask for it";

/// Why `tool_name` may not run on an entry point that has no approval card (the MCP endpoint
/// and direct builtin calls), or `None` when the call may proceed.
pub fn direct_call_refusal(tool_name: &str, args: &serde_json::Value) -> Option<&'static str> {
    if requests_root_execution(tool_name, args) {
        return Some(ROOT_EXECUTION_NEEDS_APPROVAL);
    }
    requires_unconditional_approval(tool_name).then_some(UNCONDITIONAL_APPROVAL_NEEDS_APPROVAL)
}

/// A root request that a session can never run, whatever its approval tier.
///
/// `result` is what the model receives instead of the call; `message` is the
/// same refusal in words, for the `PermissionDenied` hook payload (#3075 G2.1).
#[derive(Debug, Clone)]
pub struct RootExecutionRefusal {
    pub result: crate::mcp::types::MCPResult,
    pub message: &'static str,
}

/// The refusal for a root request that `session` can never run (a host session or an attached
/// container), whatever its approval tier. `None` when the call does not ask for root or the
/// session uses a LibrAgent-managed container. A `session` of `None` (the session is not loaded
/// in memory) is refused as a host session.
pub fn root_execution_refusal(
    tool_name: &str,
    args: &serde_json::Value,
    session: Option<&crate::repositories::SessionMetadata>,
) -> Option<RootExecutionRefusal> {
    if !requests_root_execution(tool_name, args) {
        return None;
    }
    crate::mcp::builtin::workspace::utils::root_exec_blocker_for(session).map(|blocker| {
        RootExecutionRefusal {
            result: crate::mcp::builtin::workspace::utils::root_exec_unavailable_result(blocker),
            message: blocker.message(),
        }
    })
}

pub async fn is_approval_required(tool_name: &str) -> bool {
    let config = get_tool_approvals_config().await;
    requires_approval_by_config(config, tool_name)
        || requires_hard_approval_by_config(config, tool_name)
        || requires_unconditional_approval(tool_name)
}

pub async fn is_hard_approval_required(tool_name: &str) -> bool {
    let config = get_tool_approvals_config().await;
    requires_hard_approval_by_config(config, tool_name)
        || requires_unconditional_approval(tool_name)
}

/// The approval card of one policy decision. `enforced` marks a code-enforced
/// row: it keeps its card in every mode and stops waiting after
/// [`UNCONDITIONAL_APPROVAL_TIMEOUT`] (#3523).
fn build_approval_request(
    description: String,
    input_preview: String,
    masked_arguments: Option<String>,
    enforced: bool,
) -> ToolApprovalRequest {
    ToolApprovalRequest {
        description,
        input_preview,
        masked_arguments,
        enforced_in_unsafe: enforced,
        timeout: enforced.then_some(UNCONDITIONAL_APPROVAL_TIMEOUT),
    }
}

/// Approval preview source for a tool.
///
/// `tool__selectTools` gets a dedicated renderer so the card reads as a decision
/// ("connected tools: GitHub, Slack") instead of a blob of server ids (#3519).
async fn approval_preview_source(
    tool_name: &str,
    args: &serde_json::Value,
    reused: &[String],
) -> String {
    if tool_name == crate::mcp::builtin::tool::TOOL_NAME {
        return crate::mcp::builtin::tool::select_tools_approval_preview(args).await;
    }
    mcp_server_transport_summary(tool_name, args, reused).unwrap_or_else(|| args.to_string())
}

pub async fn evaluate_tool_execution_policy(
    tool_name: &str,
    args: &serde_json::Value,
) -> ToolExecutionPolicyDecision {
    // Every check below matches the spelling the dispatcher will see (#3640):
    // routing canonicalizes the builtin server part, so policy must too.
    let canonical = canonical_tool_name(tool_name);
    let tool_name = canonical.as_ref();
    // Code-enforced approvals are not a config row: a user `tool_approvals.json`
    // can add approvals, never remove these (#3523).
    let unconditional = requires_unconditional_approval(tool_name);
    let requires_hard_approval = is_hard_approval_required(tool_name).await;
    let requires_approval = is_approval_required(tool_name).await;

    // A headless run aborts the workflow on any pending approval, so a tool that
    // would open an approval card has to refuse up front instead of hanging
    // (#3519). `tool__selectTools` is the one tool whose whole job is the card.
    // `is_headless_run` and not `wants_headless`: `libragent-cli` carries no
    // headless flag in argv but is headless all the same (G1.1).
    if tool_name == crate::mcp::builtin::tool::TOOL_NAME && crate::headless::is_headless_run() {
        return ToolExecutionPolicyDecision::Block(BlockedToolExecution {
            message: "Tool selection needs a person to approve it, and this run has no one to ask. Run `tool__selectTools` from the app, or set the assistant's tools before starting.".to_string(),
            enforced_in_unsafe: unconditional,
        });
    }

    if is_shell_tool_name(tool_name) {
        // runShell accepts `script` as an alternative to `command`; evaluate whichever was sent.
        let command = args
            .get("command")
            .and_then(|value| value.as_str())
            .or_else(|| args.get("script").and_then(|value| value.as_str()))
            .unwrap_or_default();
        let environment = args
            .get("env")
            .and_then(|value| value.as_object())
            .map(|object| {
                object
                    .iter()
                    .map(|(key, value)| (key.clone(), value.as_str().unwrap_or("").to_string()))
                    .collect::<HashMap<_, _>>()
            });
        let decision = evaluate_shell_policy(ShellPolicyContext {
            tool_name,
            command,
            workspace_dir: None,
            current_dir: None,
            environment: environment.as_ref(),
            force_approval: requires_approval,
        });

        // In a managed container root runs without the standard approval card (#2427), but keeps
        // the hard approval and the block that the same command gets without root.
        let as_root = requests_root_execution(tool_name, args);

        return match decision.action {
            ShellPolicyAction::Allow | ShellPolicyAction::RequireApproval if as_root => {
                ToolExecutionPolicyDecision::RunAsRoot
            }
            // A code-enforced tool asks in every mode, whatever tier the shell
            // policy picked for this command (#3523).
            ShellPolicyAction::Allow | ShellPolicyAction::RequireApproval if unconditional => {
                ToolExecutionPolicyDecision::RequireHardApproval(build_approval_request(
                    decision.description,
                    decision.input_preview,
                    None,
                    true,
                ))
            }
            ShellPolicyAction::Allow => ToolExecutionPolicyDecision::Allow,
            ShellPolicyAction::RequireApproval => ToolExecutionPolicyDecision::RequireApproval(
                build_approval_request(decision.description, decision.input_preview, None, false),
            ),
            ShellPolicyAction::RequireHardApproval => {
                ToolExecutionPolicyDecision::RequireHardApproval(build_approval_request(
                    decision.description,
                    decision.input_preview,
                    None,
                    unconditional,
                ))
            }
            // A blocked root command stays blocked in Unsafe mode too.
            ShellPolicyAction::Block => ToolExecutionPolicyDecision::Block(BlockedToolExecution {
                message: decision.reason,
                enforced_in_unsafe: decision.enforced_in_unsafe || as_root || unconditional,
            }),
        };
    }

    if let Some(message) = invalid_mcp_server_transport(tool_name, args) {
        return ToolExecutionPolicyDecision::Block(BlockedToolExecution {
            message,
            enforced_in_unsafe: false,
        });
    }

    let preset_install = is_catalog_preset_install(tool_name, args);
    let requires_approval = if preset_install {
        requires_approval_by_config(get_tool_approvals_config().await, tool_name)
    } else {
        requires_approval
    };

    if requires_hard_approval && !preset_install {
        let reused = if is_mcp_server_mutation(tool_name) {
            crate::mcp::builtin::tool::secrets_reused_by(args).await
        } else {
            Vec::new()
        };
        let preview_source = approval_preview_source(tool_name, args, &reused).await;
        return ToolExecutionPolicyDecision::RequireHardApproval(build_approval_request(
            build_channel_permission_description(tool_name, &preview_source),
            build_channel_permission_input_preview(&preview_source),
            is_mcp_server_mutation(tool_name).then(|| masked_mcp_server_arguments(args)),
            unconditional,
        ));
    }

    if requires_approval {
        // A server transport may hold a plain secret, so its preview is the masked summary.
        let preview_source = approval_preview_source(tool_name, args, &[]).await;
        return ToolExecutionPolicyDecision::RequireApproval(build_approval_request(
            build_channel_permission_description(tool_name, &preview_source),
            build_channel_permission_input_preview(&preview_source),
            is_mcp_server_mutation(tool_name).then(|| masked_mcp_server_arguments(args)),
            unconditional,
        ));
    }

    ToolExecutionPolicyDecision::Allow
}
