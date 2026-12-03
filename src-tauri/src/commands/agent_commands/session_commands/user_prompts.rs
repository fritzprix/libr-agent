//! Interactive user-prompt commands (#2543).

use super::super::contracts::{AgentResponse, CancelUserPromptRequest, SubmitUserPromptRequest};
use crate::agent::state::USER_PROMPT_GONE_MESSAGE;
use crate::agent::AgentSessionManager;
use crate::server::session_ownership;
use tauri::{command, State};

/// Answer the user prompt waiting for this session (#2543 requirement 4).
///
/// The value is delivered to the waiting caller only. It is never logged,
/// stored in the message history, or included in an event.
#[command]
pub async fn agent_submit_user_prompt(
    manager: State<'_, AgentSessionManager>,
    request: SubmitUserPromptRequest,
) -> Result<AgentResponse, String> {
    // Answering a waiting prompt drives the session, so it is refused while
    // another live process owns it (#2856).
    session_ownership::claim(&request.session_id).await?;
    let pending =
        crate::agent::session_manager::pending_user_prompt_in(manager.inner(), &request.session_id)
            .await
            .ok_or_else(|| USER_PROMPT_GONE_MESSAGE.to_string())?;

    if pending.request_id != request.request_id {
        return Err(USER_PROMPT_GONE_MESSAGE.to_string());
    }

    let answer = match pending.kind {
        crate::agent::state::UserPromptKind::Secret => {
            crate::agent::state::UserPromptAnswer::Secret(request.value)
        }
        crate::agent::state::UserPromptKind::Question => {
            crate::agent::state::UserPromptAnswer::Question(request.value)
        }
    };

    let delivered = manager
        .answer_user_prompt(&request.session_id, &request.request_id, answer)
        .await?;

    Ok(AgentResponse {
        success: delivered,
        message: if delivered {
            "Answer delivered to the waiting caller".to_string()
        } else {
            "The caller already stopped waiting".to_string()
        },
        data: Some(serde_json::json!({ "delivered": delivered })),
    })
}

/// Stop waiting for the user prompt without answering it (#2543).
#[command]
pub async fn agent_cancel_user_prompt(
    manager: State<'_, AgentSessionManager>,
    request: CancelUserPromptRequest,
) -> Result<AgentResponse, String> {
    let delivered = manager
        .cancel_user_prompt(&request.session_id, &request.request_id)
        .await?;

    Ok(AgentResponse {
        success: true,
        message: "Prompt cancelled".to_string(),
        data: Some(serde_json::json!({ "delivered": delivered })),
    })
}

/// The prompt waiting for a session, for recovery after a reload
/// (#2543 requirement 7). A session with no open prompt is not an error.
#[command]
pub async fn agent_get_user_prompt(
    manager: State<'_, AgentSessionManager>,
    session_id: String,
) -> Result<Option<crate::agent::state::PendingUserPromptSummary>, String> {
    Ok(crate::agent::session_manager::pending_user_prompt_in(manager.inner(), &session_id).await)
}
