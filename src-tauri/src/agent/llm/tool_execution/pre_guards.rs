//! Pre-execution guards and the `PreToolUse` `updatedInput` rewrite step
//! (#3005, #3075): what the guards checked, what the approval card shows, and
//! what the tool receives.

use super::results::{error_result, tool_result_from_mcp_result};
use crate::agent::state::AgentSession;
use crate::agent::tool_approvals::ToolExecutionPolicyDecision;
use crate::commands::agent_commands::ToolExecutionResult;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Outcome of the prepare-and-gate phase for one tool call: run it with these
/// arguments, skip it, stop the batch, or end the turn with a hook stop.
pub(super) enum PreparedCall {
    Execute(serde_json::Value),
    NextCall,
    StopBatch,
    HookStopped(String),
}

/// Pre-execution guards for one argument object (#3005).
pub(super) struct PreExecutionGuards {
    pub(super) policy_decision: ToolExecutionPolicyDecision,
    pub(super) refusal: Option<ToolRefusal>,
}

/// A refused call: what the model gets, the internal label the continuation
/// carries, and the message hooks receive (#3075 G2.1).
pub(super) struct ToolRefusal {
    /// Returned to the model instead of running the tool.
    pub(super) result: ToolExecutionResult,
    /// Internal context label for the continuation, e.g. `policy-blocked tool execution`.
    pub(super) label: &'static str,
    /// The refusal in words, for the `PermissionDenied` payload. Hooks must log
    /// what was denied and why, not the guard's internal label.
    pub(super) message: String,
}

/// Policy block and root-execution refusal for `args`.
///
/// A `PreToolUse` hook may rewrite the arguments (`updatedInput`), so the same
/// guards run again on the rewritten arguments: a hook rewrite must not walk
/// around the policy block or the host root refusal.
pub(super) async fn pre_execution_guards(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    unsafe_enabled: bool,
    tool_name: &str,
    args: &serde_json::Value,
) -> PreExecutionGuards {
    let policy_decision =
        crate::agent::tool_approvals::evaluate_tool_execution_policy(tool_name, args).await;

    // Build the refusal before moving `policy_decision`: the borrow inside
    // `blocked_execution_for_runtime` ends with this statement.
    let blocked_message = crate::agent::tool_approvals::blocked_execution_for_runtime(
        &policy_decision,
        unsafe_enabled,
    )
    .map(|blocked| blocked.message.clone());
    if let Some(message) = blocked_message {
        return PreExecutionGuards {
            policy_decision,
            refusal: Some(ToolRefusal {
                result: error_result(message.clone()),
                label: "policy-blocked tool execution",
                message,
            }),
        };
    }

    // Only the in-memory metadata is read: a session that is not loaded gets the host refusal.
    let root_refusal = {
        let active = active_sessions.read().await;
        crate::agent::tool_approvals::root_execution_refusal(
            tool_name,
            args,
            active.get(session_id).map(|session| &session.metadata),
        )
    };
    PreExecutionGuards {
        policy_decision,
        refusal: root_refusal.map(|refusal| ToolRefusal {
            result: tool_result_from_mcp_result(refusal.result),
            label: "root execution unavailable",
            message: refusal.message.to_string(),
        }),
    }
}

/// The effective call inputs after the `PreToolUse` `updatedInput` step
/// (#3005): what the guards checked, what the approval card shows, and what
/// the tool receives.
pub(super) struct EffectiveCall {
    pub(super) args: serde_json::Value,
    pub(super) args_json: String,
    pub(super) guards: PreExecutionGuards,
}

/// Outcome of the `updatedInput` step of the tool loop. Every non-`Applied`
/// outcome carries the original guards back so the loop keeps them.
pub(super) enum HookInputRewrite {
    /// No usable rewrite: the model's arguments and their guards stand.
    Unchanged(PreExecutionGuards),
    /// The rewrite was applied and passed the guards; these are the arguments
    /// the tool receives and the approval card shows.
    Applied(EffectiveCall),
    /// The rewrite was applied but the re-run guards refused it: the tool
    /// must not run, and this result is returned instead. Carries the arguments
    /// the hook asked to run and the refusal, so `PermissionDenied` reports the
    /// call that was actually denied (#3075 G2.1).
    Refused {
        args: serde_json::Value,
        refusal: ToolRefusal,
    },
}

/// One step of the tool loop (#3005, gatekeeper G1.4/G1.5): apply the hook's
/// `updatedInput`. Only a JSON object may replace the argument object — a
/// string, number, or array would make every key-reading guard see nothing,
/// so anything else is ignored with a visible warning and the original
/// arguments stand. A `Block` decision ignores any rewrite: the call never
/// runs. A stop (`continue: false`) likewise ignores any rewrite, so a refused
/// rewrite cannot hide the stop from the gate (#3004). A usable rewrite re-runs
/// the same policy and root guards, so a hook cannot walk a command around them
/// that the model could not run.
pub(super) async fn apply_hook_input_rewrite(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    unsafe_enabled: bool,
    tool_name: &str,
    outcome: &crate::services::hooks::HookDispatchResult,
    original_args_json: &str,
    original_guards: PreExecutionGuards,
) -> HookInputRewrite {
    let rewrite = outcome.updated_input.clone().filter(|_| {
        !outcome.stops_processing
            && outcome.decision != Some(crate::services::hooks::HookDecision::Block)
    });
    let Some(rewritten) = rewrite else {
        return HookInputRewrite::Unchanged(original_guards);
    };
    // Non-object rewrites are already rejected at parse time in
    // `hooks/output.rs`, so `updated_input` is object-or-none by contract
    // (#3005 G2.3): no second check here.
    let args_json =
        serde_json::to_string(&rewritten).unwrap_or_else(|_| original_args_json.to_string());
    let guards = pre_execution_guards(
        active_sessions,
        session_id,
        unsafe_enabled,
        tool_name,
        &rewritten,
    )
    .await;
    let mut guards = guards;
    match guards.refusal.take() {
        Some(refusal) => HookInputRewrite::Refused {
            args: rewritten,
            refusal,
        },
        None => HookInputRewrite::Applied(EffectiveCall {
            args: rewritten,
            args_json,
            guards,
        }),
    }
}
