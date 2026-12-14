//! Tool-batch orchestration: the loop that walks a batch of tool calls,
//! delegating each phase to its module — guards and the `updatedInput` rewrite
//! ([`pre_guards`]), `PreToolUse` hook gating ([`pre_tool_hooks`]), approval
//! and execution ([`approval_run`]), post-tool hooks ([`post_tool_hooks`]),
//! and hook-stop settlement ([`hook_stop`]).

use super::approval::ToolExecutionContext;
use super::approval_run::run_and_record_tool_call;
use super::hook_stop::stop_turn_from_hook;
use super::post_tool_hooks::dispatch_permission_denied_hook;
use super::pre_guards::{pre_execution_guards, PreparedCall};
use super::pre_tool_hooks::dispatch_pre_tool_hook_and_gate;
use super::results::{
    args_parse_error_result, error_result, inject_cancel_tombstones_for_remaining,
    session_cancel_requested,
};
use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::natural_recovery::{
    build_loop_prevention_guidance, loop_prevention_tool_result, LoopPreventionShortCircuit,
};
use crate::agent::llm::tool_args_validation::inspect_tool_call_arguments;
use crate::agent::state::AgentSession;
use crate::agent::types::{ToolCall, ToolCallFunction};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

pub async fn execute_tool_calls(
    session_repo: Arc<dyn SessionRepository>,
    active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: Arc<MCPServiceProxyManager>,
    dispatcher: Arc<dyn AgentEventDispatcher>,
    session_id: String,
    tool_calls: Vec<ToolCall>,
    loop_prevention_short_circuits: HashMap<String, LoopPreventionShortCircuit>,
) {
    let (cancellation_token, workflow_execution) = {
        let active = active_sessions.read().await;
        match active.get(&session_id) {
            Some(session) => (
                session.cancellation_token.clone(),
                // Capture the id this batch's execution was started with
                // (#3131 G1.1): every dispatch in this batch carries it to
                // `call_tool_with_execution`, so a terminate (or a newer
                // execution) that lands during hook/approval awaits rejects
                // the batch's remaining calls even when they reach dispatch
                // only after the terminate.
                session
                    .workflow_execution
                    .load(std::sync::atomic::Ordering::SeqCst),
            ),
            None => {
                log::warn!(
                    "execute_tool_calls: session {} not found; skipping tool batch",
                    session_id
                );
                return;
            }
        }
    };

    let context = ToolExecutionContext {
        session_repo: &session_repo,
        active_sessions: &active_sessions,
        proxy_manager: &proxy_manager,
        dispatcher: dispatcher.as_ref(),
        session_id: &session_id,
        workflow_execution,
    };

    // Index-based loop (not `for tool_calls`) so a mid-batch cancel can
    // tombstone `tool_calls[index..]` and break without consuming the iterator.
    // Every continue/success path must bump `index` before the next check.
    let mut index = 0;
    while index < tool_calls.len() {
        if session_cancel_requested(&active_sessions, &session_id, &cancellation_token).await {
            inject_cancel_tombstones_for_remaining(&context, &tool_calls[index..]).await;
            break;
        }

        let tool_call = &tool_calls[index];
        match prepare_and_gate_tool_call(
            &context,
            tool_call,
            loop_prevention_short_circuits.get(&tool_call.id),
            &tool_calls[index + 1..],
        )
        .await
        {
            PreparedCall::Execute(args) => {
                if let Some(stop_reason) = run_and_record_tool_call(
                    &context,
                    &cancellation_token,
                    &tool_call.id,
                    &tool_call.function.name,
                    args,
                )
                .await
                {
                    stop_turn_from_hook(
                        context.session_repo,
                        context.active_sessions,
                        context.proxy_manager,
                        context.dispatcher,
                        &crate::agent::workflow::LlmCompletionRestart,
                        context.session_id,
                        &tool_calls[index + 1..],
                        &stop_reason,
                    )
                    .await;
                    break;
                }
                index += 1;
            }
            PreparedCall::NextCall => index += 1,
            PreparedCall::StopBatch => break,
            PreparedCall::HookStopped(stop_reason) => {
                cancellation_token.cancel();
                context
                    .continue_after_tool(
                        &tool_call.id,
                        error_result(stop_reason.clone()),
                        "hook-stopped tool execution",
                    )
                    .await;
                stop_turn_from_hook(
                    context.session_repo,
                    context.active_sessions,
                    context.proxy_manager,
                    context.dispatcher,
                    &crate::agent::workflow::LlmCompletionRestart,
                    context.session_id,
                    &tool_calls[index + 1..],
                    &stop_reason,
                )
                .await;
                break;
            }
        }
    }
}

async fn prepare_and_gate_tool_call(
    context: &ToolExecutionContext<'_>,
    tool_call: &ToolCall,
    short_circuit: Option<&LoopPreventionShortCircuit>,
    remaining_calls: &[ToolCall],
) -> PreparedCall {
    let ToolCall {
        id: tool_call_id,
        function,
        ..
    } = tool_call;
    let ToolCallFunction {
        name: tool_name,
        arguments: args_str,
    } = function;

    context.emit_tool_execution_started(tool_name);

    if let Some(short_circuit) = short_circuit {
        let guidance = build_loop_prevention_guidance(short_circuit);
        context
            .continue_after_tool(
                tool_call_id,
                loop_prevention_tool_result(&guidance),
                "loop prevention short-circuit",
            )
            .await;
        return PreparedCall::NextCall;
    }

    let Some(args) = parse_tool_call_args(context, tool_call_id, tool_name, args_str).await else {
        return PreparedCall::NextCall;
    };

    let unsafe_enabled = context.current_unsafe_mode().await;
    let mut guards = pre_execution_guards(
        context.active_sessions,
        context.session_id,
        unsafe_enabled,
        tool_name,
        &args,
    )
    .await;
    if let Some(refusal) = guards.refusal.take() {
        dispatch_permission_denied_hook(context.session_id, tool_name, &args, &refusal.message)
            .await;
        context
            .continue_after_tool(tool_call_id, refusal.result, refusal.label)
            .await;
        return PreparedCall::NextCall;
    }

    dispatch_pre_tool_hook_and_gate(
        context,
        tool_call,
        args,
        guards,
        unsafe_enabled,
        remaining_calls,
    )
    .await
}

async fn parse_tool_call_args(
    context: &ToolExecutionContext<'_>,
    tool_call_id: &str,
    tool_name: &str,
    args_str: &str,
) -> Option<serde_json::Value> {
    match inspect_tool_call_arguments(args_str) {
        Ok(map) => Some(serde_json::Value::Object(map)),
        Err((kind, parse_error)) => {
            log::error!(
                "Failed to parse tool arguments for {}: {} ({})",
                tool_name,
                parse_error,
                kind.as_error_kind()
            );
            let max_output_tokens = context.configured_max_output_tokens().await;
            context
                .continue_after_tool(
                    tool_call_id,
                    args_parse_error_result(
                        tool_name,
                        args_str,
                        kind,
                        &parse_error,
                        max_output_tokens,
                    ),
                    "failed tool parse",
                )
                .await;
            None
        }
    }
}
