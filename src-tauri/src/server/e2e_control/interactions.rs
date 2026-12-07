//! Session interaction handlers for the E2E control plane: the pending
//! interactions snapshot, answering a user prompt, responding to a tool
//! approval, and driving the circuit-breaker Resume.

use std::convert::Infallible;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use warp::http::StatusCode;

use crate::agent::session_manager::{
    approvals::{list_pending_approvals_in, respond_tool_approval},
    pending_user_prompt_in, PendingApprovalSummary,
};
use crate::agent::state::PendingUserPromptSummary;
use crate::agent::AgentSessionManager;
use crate::server::e2e_control::circuit_break::{
    pending_circuit_break, resume_circuit_break_message, PendingCircuitBreak,
};
use crate::server::handlers::helpers::resolve_http_session_ref;
use crate::server::handlers::prompts::{
    plan_user_prompt_action, PlannedPromptAction, UserPromptBody,
};

use super::handlers::{json_error, json_ok, JsonReply};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInteractionsSnapshot {
    pub session_id: String,
    pub pending_user_prompt: Option<PendingUserPromptSummary>,
    pub pending_approvals: Vec<PendingApprovalSummary>,
    pub pending_circuit_break: Option<PendingCircuitBreak>,
}

/// The circuit break waiting for a Resume click, read from the session's
/// in-memory message cache. `None` for an unknown session or no waiting break.
async fn pending_circuit_break_in(
    manager: &AgentSessionManager,
    session_id: &str,
) -> Option<PendingCircuitBreak> {
    let messages = {
        let active = manager.active_sessions().read().await;
        active.get(session_id)?.messages.clone()
    };
    let messages = messages.read().await;
    pending_circuit_break(&messages)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalBody {
    pub tool_call_id: String,
    pub approved: bool,
}

pub(crate) async fn handle_get_interactions(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    if !manager
        .active_sessions()
        .read()
        .await
        .contains_key(&session_id)
    {
        return Ok(json_error(
            StatusCode::NOT_FOUND,
            format!("Session not found: {session_id}"),
        ));
    }
    let snapshot = SessionInteractionsSnapshot {
        session_id: session_id.clone(),
        pending_user_prompt: pending_user_prompt_in(manager.as_ref(), &session_id).await,
        pending_approvals: list_pending_approvals_in(manager.active_sessions(), &session_id).await,
        pending_circuit_break: pending_circuit_break_in(manager.as_ref(), &session_id).await,
    };
    Ok(json_ok(&snapshot))
}

pub(crate) async fn handle_user_prompt(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: UserPromptBody,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };

    let pending = pending_user_prompt_in(manager.as_ref(), &session_id).await;
    let planned = match plan_user_prompt_action(pending.as_ref(), &body) {
        Ok(planned) => planned,
        Err((status, error)) => return Ok(json_error(status, error)),
    };

    let delivered = match planned {
        PlannedPromptAction::Answer(answer) => {
            match manager
                .answer_user_prompt(&session_id, &body.request_id, answer)
                .await
            {
                Ok(delivered) => delivered,
                Err(error) => return Ok(json_error(StatusCode::CONFLICT, error)),
            }
        }
        PlannedPromptAction::Cancel => {
            match manager
                .cancel_user_prompt(&session_id, &body.request_id)
                .await
            {
                Ok(delivered) => delivered,
                Err(error) => return Ok(json_error(StatusCode::CONFLICT, error)),
            }
        }
    };

    Ok(json_ok(&serde_json::json!({ "delivered": delivered })))
}

/// Map a tool-approval rejection message to the HTTP status the handler
/// answers with. Extracted so the status mapping is covered by tests.
pub fn tool_approval_error_status(message: &str) -> StatusCode {
    if message.contains("not found") {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    }
}

pub(crate) async fn handle_tool_approval(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
    body: ToolApprovalBody,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    match respond_tool_approval(
        manager.as_ref(),
        &session_id,
        &body.tool_call_id,
        body.approved,
    )
    .await
    {
        Ok(()) => Ok(json_ok(&serde_json::json!({ "ok": true }))),
        Err(error) => Ok(json_error(tool_approval_error_status(&error), error)),
    }
}

/// Drive the circuit-breaker Resume path (#2901): inject the same assistant
/// `ui__resumeCircuitBreak` tool-call message the GUI Resume button sends.
/// Distinct from the Session API reload route `POST /api/sessions/:id/resume`
/// (#2898), which does not touch the circuit-breaker dialog.
pub(crate) async fn handle_circuit_break_resume(
    session_ref: String,
    manager: Arc<AgentSessionManager>,
) -> Result<JsonReply, Infallible> {
    let session_id = match resolve_http_session_ref(&session_ref).await {
        Ok(id) => id,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    let pending = pending_circuit_break_in(manager.as_ref(), &session_id).await;
    let (tool_name, repetition_count, kind) = match plan_circuit_break_resume(pending) {
        Ok(plan) => plan,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    let message = resume_circuit_break_message(&session_id, &tool_name, repetition_count, &kind);
    match manager.handle_llm_response(session_id, message).await {
        Ok(()) => Ok(json_ok(&serde_json::json!({
            "ok": true,
            "resumedTool": tool_name,
            "repetitionCount": repetition_count,
        }))),
        Err(error) => Ok(json_error(StatusCode::CONFLICT, error)),
    }
}

/// The pure dispatch decision behind [`handle_circuit_break_resume`]: a
/// session with no waiting circuit breaker is rejected with 409, and a
/// waiting one yields the tool name, repetition count, and cause kind
/// (#2957) to inject. Tested directly because a live `AgentSessionManager`
/// needs a Tauri `AppHandle` that integration tests cannot construct.
pub fn plan_circuit_break_resume(
    pending: Option<PendingCircuitBreak>,
) -> Result<(String, u64, String), (StatusCode, &'static str)> {
    match pending {
        Some(pending) => Ok((pending.tool_name, pending.repetition_count, pending.kind)),
        None => Err((
            StatusCode::CONFLICT,
            "no circuit breaker is waiting for resume on this session",
        )),
    }
}
