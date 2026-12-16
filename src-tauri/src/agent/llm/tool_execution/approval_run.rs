//! Approval gate and tool execution: user approval outcomes and the
//! run-and-record step that wraps the actual tool call (#2925, #3004).

use super::approval::{ApprovalOutcome, ToolExecutionContext};
use super::post_tool_hooks::{
    dispatch_permission_denied_hook, dispatch_post_tool_use_failure_hook,
    dispatch_post_tool_use_hook, post_tool_response,
};
use super::results::{
    cancelled_tool_result, error_result, inject_cancel_tombstones_for_remaining,
    session_cancel_requested, timed_out_result,
};
use crate::agent::state::PendingApprovalKind;
use crate::agent::types::ToolCall;
use crate::commands::agent_commands::ToolCancellation;
use tokio_util::sync::CancellationToken;

pub(super) enum GateStep {
    Execute,
    NextCall,
    StopBatch,
}

pub(super) struct ToolCallInput<'a> {
    pub(super) id: &'a str,
    pub(super) name: &'a str,
    pub(super) args_str: &'a str,
}

impl<'a> ToolCallInput<'a> {
    pub(super) fn new(id: &'a str, name: &'a str, args_str: &'a str) -> Self {
        Self { id, name, args_str }
    }
}

pub(super) async fn handle_approval_outcome(
    context: &ToolExecutionContext<'_>,
    call: &ToolCallInput<'_>,
    args: &serde_json::Value,
    approval_request: &crate::agent::tool_approvals::ToolApprovalRequest,
    approval_kind: PendingApprovalKind,
    remaining_calls: &[ToolCall],
) -> GateStep {
    match context
        .request_approval(
            call.id,
            call.name,
            call.args_str,
            approval_request,
            approval_kind,
        )
        .await
    {
        ApprovalOutcome::Approved => GateStep::Execute,
        ApprovalOutcome::Rejected => {
            let reason = "User rejected the tool execution.";
            dispatch_permission_denied_hook(context.session_id, call.name, args, reason).await;
            context
                .continue_after_tool(call.id, error_result(reason), "tool rejection")
                .await;
            // User rejected this tool — cancel remaining calls in the batch too.
            inject_cancel_tombstones_for_remaining(context, remaining_calls).await;
            GateStep::StopBatch
        }
        ApprovalOutcome::TimedOut => {
            // The user never answered the code-enforced card (#3523). Close this
            // call with guidance instead of stalling, and tombstone the rest of
            // the batch exactly like a rejection.
            context
                .continue_after_tool(call.id, timed_out_result(call.name), "approval timeout")
                .await;
            inject_cancel_tombstones_for_remaining(context, remaining_calls).await;
            GateStep::StopBatch
        }
        ApprovalOutcome::ChannelClosed => {
            let session_status = {
                let active = context.active_sessions.read().await;
                active
                    .get(context.session_id)
                    .map(|s| s.metadata.status.clone())
            };
            if !crate::agent::workflow::should_continue_after_approval_channel_closed(
                session_status.as_ref(),
            ) {
                log::info!(
                    "Session {} is no longer active and busy ({:?}) after approval channel closure; cleanly discarding workflow continuation",
                    context.session_id,
                    session_status
                );
                return GateStep::StopBatch;
            }

            // Cancel/terminate dropped the approval waiter while the session is still active and busy.
            // Close this call and let the cancel check at the top tombstone any remainder.
            context
                .continue_after_tool(call.id, cancelled_tool_result(), "approval cancelled")
                .await;
            GateStep::NextCall
        }
    }
}

pub(super) async fn run_and_record_tool_call(
    context: &ToolExecutionContext<'_>,
    cancellation_token: &CancellationToken,
    tool_call_id: &str,
    tool_name: &str,
    args: serde_json::Value,
) -> Option<String> {
    // `args` is moved into `execute_tool` below; keep a copy for the
    // PostToolUse hook envelope.
    let post_tool_input = args.clone();
    let execution_started = std::time::Instant::now();
    let (mut result, process_was_cancelled) = context
        .proxy_manager
        .run_with_process_cancel_scope(
            context.session_id,
            crate::agent::state::with_tool_call_id(
                tool_call_id.to_string(),
                context.execute_tool(tool_name, args),
            ),
        )
        .await;
    result.execution_duration_ms = Some(execution_started.elapsed().as_millis() as u64);
    if result.is_error
        && (process_was_cancelled
            || session_cancel_requested(
                context.active_sessions,
                context.session_id,
                cancellation_token,
            )
            .await)
    {
        result.cancellation = Some(ToolCancellation::user());
    }
    let tool_ended_with_error = result.is_error;
    // Captured before the result is moved: the `PostToolUse` envelope carries
    // the real tool result (#3004).
    let post_tool_envelope = (!tool_ended_with_error).then(|| post_tool_response(&result));

    // PostToolUse / PostToolUseFailure hook (#2925, #3004 G1.2, #3006): evaluate
    // BEFORE `continue_after_tool` so `additionalContext`, `block` feedback, and
    // `continue: false` take effect before the next completion is requested.
    let post_tool_stop_reason = if !tool_ended_with_error {
        dispatch_post_tool_use_hook(
            context.session_id,
            tool_name,
            post_tool_input,
            post_tool_envelope,
            cancellation_token,
        )
        .await
    } else {
        dispatch_post_tool_use_failure_hook(
            context.session_id,
            tool_name,
            post_tool_input,
            &result,
            cancellation_token,
        )
        .await
    };

    context
        .continue_after_tool(tool_call_id, result, "tool execution")
        .await;

    post_tool_stop_reason
}
