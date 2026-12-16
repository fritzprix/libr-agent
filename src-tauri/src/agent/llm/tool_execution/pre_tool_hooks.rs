//! `PreToolUse` dispatch, gate, and the pure decision resolvers that combine
//! runtime approval policy with hook decisions (#2925, #3005, #3006).

use super::approval::ToolExecutionContext;
use super::approval_run::{handle_approval_outcome, GateStep, ToolCallInput};
use super::post_tool_hooks::dispatch_permission_denied_hook;
use super::pre_guards::{
    apply_hook_input_rewrite, HookInputRewrite, PreExecutionGuards, PreparedCall,
};
use super::results::error_result;
use crate::agent::state::PendingApprovalKind;
use crate::agent::tool_approvals::ToolExecutionPolicyDecision;
use crate::agent::types::ToolCall;

struct PreToolHookStage {
    args: serde_json::Value,
    args_json: String,
    guards: PreExecutionGuards,
    outcome: crate::services::hooks::HookDispatchResult,
}

async fn dispatch_pre_tool_hook_and_rewrite(
    context: &ToolExecutionContext<'_>,
    tool_call: &ToolCall,
    args: serde_json::Value,
    guards: PreExecutionGuards,
    unsafe_enabled: bool,
) -> Option<PreToolHookStage> {
    let tool_call_id = tool_call.id.as_str();
    let tool_name = tool_call.function.name.as_str();
    let args_str = tool_call.function.arguments.as_str();
    // PreToolUse hook (#2925): runs after hard security/root guards and before
    // approval/execution. Applies matcher on `tool_name` and `permissionDecision`
    // (allow / deny / ask).
    let mut pre_tool_params = crate::services::hooks::HookEnvelopeParams::new(
        context.session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PreToolUse,
    );
    pre_tool_params.tool_name = Some(tool_name.to_string());
    pre_tool_params.tool_input = Some(args.clone());
    let pre_tool_outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::PreToolUse,
        tool_name,
        &pre_tool_params,
        context.session_id,
    )
    .await;
    if let Some(ctx) = pre_tool_outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(context.session_id, &ctx);
    }

    // `updatedInput` (#3005): apply the hook's rewrite through the
    // production step `apply_hook_input_rewrite` — object-only, Block or a
    // stop drops it, and the rewritten arguments re-run every guard.
    let rewrite = apply_hook_input_rewrite(
        context.active_sessions,
        context.session_id,
        unsafe_enabled,
        tool_name,
        &pre_tool_outcome,
        args_str,
        guards,
    )
    .await;
    let (args, guards, args_json) = match rewrite {
        HookInputRewrite::Unchanged(guards) => (args, guards, args_str.to_string()),
        HookInputRewrite::Refused { args, refusal } => {
            dispatch_permission_denied_hook(context.session_id, tool_name, &args, &refusal.message)
                .await;
            context
                .continue_after_tool(tool_call_id, refusal.result, refusal.label)
                .await;
            return None;
        }
        HookInputRewrite::Applied(effective) => {
            (effective.args, effective.guards, effective.args_json)
        }
    };
    Some(PreToolHookStage {
        args,
        args_json,
        guards,
        outcome: pre_tool_outcome,
    })
}

pub(super) async fn dispatch_pre_tool_hook_and_gate(
    context: &ToolExecutionContext<'_>,
    tool_call: &ToolCall,
    args: serde_json::Value,
    guards: PreExecutionGuards,
    unsafe_enabled: bool,
    remaining_calls: &[ToolCall],
) -> PreparedCall {
    let Some(stage) =
        dispatch_pre_tool_hook_and_rewrite(context, tool_call, args, guards, unsafe_enabled).await
    else {
        return PreparedCall::NextCall;
    };

    if stage.outcome.stops_processing {
        let stop_reason = stage
            .outcome
            .stop_message("PreToolUse hook stopped processing.");
        return PreparedCall::HookStopped(stop_reason);
    }

    let policy_decision = &stage.guards.policy_decision;
    let yolo_enabled = context.current_yolo_mode().await;
    let is_hard_approval = matches!(
        policy_decision,
        ToolExecutionPolicyDecision::RequireHardApproval(_)
    );
    let base_approval_request = crate::agent::tool_approvals::approval_request_for_runtime(
        policy_decision,
        yolo_enabled,
        unsafe_enabled,
    )
    .cloned();

    let call = ToolCallInput::new(
        tool_call.id.as_str(),
        tool_call.function.name.as_str(),
        stage.args_json.as_str(),
    );
    match apply_pre_tool_hook_decision(
        call.name,
        call.args_str,
        base_approval_request,
        is_hard_approval,
        stage.outcome.decision,
        stage.outcome.reason,
    ) {
        PreToolHookResolution::Block { reason } => {
            dispatch_permission_denied_hook(context.session_id, call.name, &stage.args, &reason)
                .await;
            context
                .continue_after_tool(call.id, error_result(reason), "hook-blocked tool execution")
                .await;
            PreparedCall::NextCall
        }
        PreToolHookResolution::Execute => PreparedCall::Execute(stage.args),
        PreToolHookResolution::RequestApproval {
            request: approval_request,
            kind: approval_kind,
        } => {
            let mut perm_params = crate::services::hooks::HookEnvelopeParams::new(
                context.session_id,
                std::path::PathBuf::from("."),
                crate::services::hooks::HookEvent::PermissionRequest,
            );
            perm_params.tool_name = Some(call.name.to_string());
            perm_params.tool_input = Some(stage.args.clone());
            let perm_outcome = crate::services::hooks::dispatch_hook_event(
                crate::services::hooks::HookEvent::PermissionRequest,
                call.name,
                &perm_params,
                context.session_id,
            )
            .await;
            if let Some(ctx) = perm_outcome.joined_additional_context() {
                crate::services::hooks::push_turn_hook_context(context.session_id, &ctx);
            }
            if perm_outcome.stops_processing {
                let stop_reason =
                    perm_outcome.stop_message("PermissionRequest hook stopped processing.");
                return PreparedCall::HookStopped(stop_reason);
            }
            match apply_permission_request_hook_decision(
                call.name,
                is_hard_approval,
                perm_outcome.decision,
                perm_outcome.reason.clone(),
            ) {
                PermissionRequestResolution::Deny { reason } => {
                    dispatch_permission_denied_hook(
                        context.session_id,
                        call.name,
                        &stage.args,
                        &reason,
                    )
                    .await;
                    context
                        .continue_after_tool(
                            call.id,
                            error_result(reason),
                            "permission-request hook denied tool execution",
                        )
                        .await;
                    PreparedCall::NextCall
                }
                PermissionRequestResolution::Allow => {
                    let rewrite = apply_hook_input_rewrite(
                        context.active_sessions,
                        context.session_id,
                        unsafe_enabled,
                        call.name,
                        &perm_outcome,
                        call.args_str,
                        stage.guards,
                    )
                    .await;
                    match rewrite {
                        HookInputRewrite::Unchanged(_) => PreparedCall::Execute(stage.args),
                        HookInputRewrite::Refused { args, refusal } => {
                            dispatch_permission_denied_hook(
                                context.session_id,
                                call.name,
                                &args,
                                &refusal.message,
                            )
                            .await;
                            context
                                .continue_after_tool(call.id, refusal.result, refusal.label)
                                .await;
                            PreparedCall::NextCall
                        }
                        HookInputRewrite::Applied(effective) => {
                            // G1.1 (#3006): re-check whether the rewritten arguments
                            // escalated to a hard approval; hooks cannot bypass hard
                            // approvals even via `PermissionRequest` + `updatedInput`.
                            if let Some(hard_request) = hard_approval_after_permission_rewrite(
                                &effective.guards.policy_decision,
                                yolo_enabled,
                                unsafe_enabled,
                            ) {
                                let rewritten_call = ToolCallInput::new(
                                    call.id,
                                    call.name,
                                    effective.args_json.as_str(),
                                );
                                match handle_approval_outcome(
                                    context,
                                    &rewritten_call,
                                    &effective.args,
                                    &hard_request,
                                    PendingApprovalKind::Hard,
                                    remaining_calls,
                                )
                                .await
                                {
                                    GateStep::Execute => PreparedCall::Execute(effective.args),
                                    GateStep::NextCall => PreparedCall::NextCall,
                                    GateStep::StopBatch => PreparedCall::StopBatch,
                                }
                            } else {
                                PreparedCall::Execute(effective.args)
                            }
                        }
                    }
                }
                PermissionRequestResolution::Ask => {
                    match handle_approval_outcome(
                        context,
                        &call,
                        &stage.args,
                        &approval_request,
                        approval_kind,
                        remaining_calls,
                    )
                    .await
                    {
                        GateStep::Execute => PreparedCall::Execute(stage.args),
                        GateStep::NextCall => PreparedCall::NextCall,
                        GateStep::StopBatch => PreparedCall::StopBatch,
                    }
                }
            }
        }
    }
}

/// Resolution of a `PermissionRequest` hook decision (#3006).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PermissionRequestResolution {
    Allow,
    Ask,
    Deny { reason: String },
}

pub(crate) fn apply_permission_request_hook_decision(
    tool_name: &str,
    is_hard_approval: bool,
    decision: Option<crate::services::hooks::HookDecision>,
    reason: Option<String>,
) -> PermissionRequestResolution {
    let trimmed_reason = reason.filter(|r| !r.trim().is_empty());
    match decision {
        Some(crate::services::hooks::HookDecision::Block) => PermissionRequestResolution::Deny {
            reason: trimmed_reason.unwrap_or_else(|| {
                format!("Tool '{}' denied by PermissionRequest hook.", tool_name)
            }),
        },
        Some(crate::services::hooks::HookDecision::Allow) if !is_hard_approval => {
            PermissionRequestResolution::Allow
        }
        _ => PermissionRequestResolution::Ask,
    }
}

/// If a `PermissionRequest` `allow` + `updatedInput` rewrite escalated the
/// tool call to a hard approval, return that hard approval request so the user
/// is still prompted with the rewritten arguments (#3006 G1.1).
pub(crate) fn hard_approval_after_permission_rewrite(
    policy_decision: &ToolExecutionPolicyDecision,
    yolo_enabled: bool,
    unsafe_enabled: bool,
) -> Option<crate::agent::tool_approvals::ToolApprovalRequest> {
    if !matches!(
        policy_decision,
        ToolExecutionPolicyDecision::RequireHardApproval(_)
    ) {
        return None;
    }
    crate::agent::tool_approvals::approval_request_for_runtime(
        policy_decision,
        yolo_enabled,
        unsafe_enabled,
    )
    .cloned()
}

/// Resolution of combining runtime tool-approval policy with a `PreToolUse` hook
/// decision (#2925 G1.2). Pure so every policy × hook-decision cell is unit-tested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PreToolHookResolution {
    Execute,
    RequestApproval {
        request: crate::agent::tool_approvals::ToolApprovalRequest,
        kind: PendingApprovalKind,
    },
    Block {
        reason: String,
    },
}

pub(crate) fn apply_pre_tool_hook_decision(
    tool_name: &str,
    args_str: &str,
    approval_request: Option<crate::agent::tool_approvals::ToolApprovalRequest>,
    is_hard_approval: bool,
    decision: Option<crate::services::hooks::HookDecision>,
    reason: Option<String>,
) -> PreToolHookResolution {
    let trimmed_reason = reason.filter(|r| !r.trim().is_empty());
    match decision {
        Some(crate::services::hooks::HookDecision::Block) => PreToolHookResolution::Block {
            reason: trimmed_reason
                .unwrap_or_else(|| format!("Tool '{}' blocked by PreToolUse hook.", tool_name)),
        },
        Some(crate::services::hooks::HookDecision::Allow) if !is_hard_approval => {
            PreToolHookResolution::Execute
        }
        Some(crate::services::hooks::HookDecision::Ask) => {
            let kind = if is_hard_approval {
                PendingApprovalKind::Hard
            } else {
                PendingApprovalKind::Standard
            };
            let request = approval_request.unwrap_or_else(|| {
                crate::agent::tool_approvals::ToolApprovalRequest {
                    description: trimmed_reason.unwrap_or_else(|| {
                        format!("PreToolUse hook requested confirmation for {tool_name}")
                    }),
                    input_preview: args_str.to_string(),
                    masked_arguments: None,
                    enforced_in_unsafe: false,
                    timeout: None,
                }
            });
            PreToolHookResolution::RequestApproval { request, kind }
        }
        _ => match approval_request {
            Some(request) => PreToolHookResolution::RequestApproval {
                request,
                kind: if is_hard_approval {
                    PendingApprovalKind::Hard
                } else {
                    PendingApprovalKind::Standard
                },
            },
            None => PreToolHookResolution::Execute,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_permission_request_hook_decision, PermissionRequestResolution};
    use crate::services::hooks::HookDecision;

    #[test]
    fn permission_request_hook_decision_matrix() {
        assert_eq!(
            apply_permission_request_hook_decision(
                "workspace__runShell",
                false,
                Some(HookDecision::Allow),
                None,
            ),
            PermissionRequestResolution::Allow
        );
        // Hard approval cannot be bypassed by a PermissionRequest hook.
        assert_eq!(
            apply_permission_request_hook_decision(
                "workspace__runShell",
                true,
                Some(HookDecision::Allow),
                None,
            ),
            PermissionRequestResolution::Ask
        );
        assert_eq!(
            apply_permission_request_hook_decision(
                "workspace__runShell",
                false,
                Some(HookDecision::Block),
                Some("policy denied".to_string()),
            ),
            PermissionRequestResolution::Deny {
                reason: "policy denied".to_string(),
            }
        );
        assert_eq!(
            apply_permission_request_hook_decision(
                "workspace__runShell",
                false,
                Some(HookDecision::Ask),
                None,
            ),
            PermissionRequestResolution::Ask
        );
    }
}
