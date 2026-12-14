use tauri_mcp_agent_lib::agent::state::{
    PendingUserPromptSummary, UserPromptAnswer, UserPromptKind, UserPromptPayload,
    USER_PROMPT_GONE_MESSAGE,
};
use tauri_mcp_agent_lib::server::e2e_control::{
    plan_user_prompt_action, tool_approval_error_status, PlannedPromptAction, UserPromptBody,
};
use warp::http::StatusCode;

fn pending(kind: UserPromptKind, request_id: &str) -> PendingUserPromptSummary {
    let payload = match kind {
        UserPromptKind::Secret => UserPromptPayload::Secret {
            variable_name: "E2E_SECRET".to_string(),
            label: "secret".to_string(),
            reuse_note: None,
        },
        UserPromptKind::Question => UserPromptPayload::Question { questions: vec![] },
    };
    PendingUserPromptSummary {
        request_id: request_id.to_string(),
        kind,
        payload,
        created_at: chrono::Utc::now(),
    }
}

fn body(request_id: &str, action: &str, value: Option<&str>) -> UserPromptBody {
    UserPromptBody {
        request_id: request_id.to_string(),
        action: action.to_string(),
        value: value.map(str::to_string),
    }
}

#[test]
fn stale_request_id_is_rejected_with_gone_message() {
    let waiting = pending(UserPromptKind::Secret, "req-1");
    let err = plan_user_prompt_action(Some(&waiting), &body("req-2", "answer", Some("x")))
        .expect_err("stale requestId must be rejected");
    assert_eq!(err.0, StatusCode::NOT_FOUND);
    assert_eq!(err.1, USER_PROMPT_GONE_MESSAGE);
}

#[test]
fn absent_prompt_is_rejected_like_a_stale_one() {
    let err = plan_user_prompt_action(None, &body("req-1", "answer", Some("x")))
        .expect_err("no waiting prompt must be rejected");
    assert_eq!(err.0, StatusCode::NOT_FOUND);
    assert_eq!(err.1, USER_PROMPT_GONE_MESSAGE);
}

#[test]
fn answer_maps_prompt_kind_to_the_matching_answer_variant() {
    let waiting = pending(UserPromptKind::Secret, "req-1");
    let planned = plan_user_prompt_action(Some(&waiting), &body("req-1", "answer", Some("s3cret")))
        .expect("matching requestId + value must plan an answer");
    assert_eq!(
        planned,
        PlannedPromptAction::Answer(UserPromptAnswer::Secret("s3cret".to_string()))
    );

    let question = pending(UserPromptKind::Question, "req-1");
    let planned = plan_user_prompt_action(Some(&question), &body("req-1", "answer", Some("42")))
        .expect("question prompts accept an answer too");
    assert_eq!(
        planned,
        PlannedPromptAction::Answer(UserPromptAnswer::Question("42".to_string()))
    );
}

#[test]
fn answer_without_value_is_a_bad_request() {
    let waiting = pending(UserPromptKind::Secret, "req-1");
    let err = plan_user_prompt_action(Some(&waiting), &body("req-1", "answer", None))
        .expect_err("answer without value must fail");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert!(err.1.contains("Missing value"));
}

#[test]
fn cancel_action_is_planned_without_a_value() {
    let waiting = pending(UserPromptKind::Question, "req-1");
    let planned = plan_user_prompt_action(Some(&waiting), &body("req-1", "cancel", None))
        .expect("cancel needs no value");
    assert_eq!(planned, PlannedPromptAction::Cancel);
}

#[test]
fn unknown_action_is_a_bad_request() {
    let waiting = pending(UserPromptKind::Secret, "req-1");
    let err = plan_user_prompt_action(Some(&waiting), &body("req-1", "explode", Some("x")))
        .expect_err("unknown action must fail");
    assert_eq!(err.0, StatusCode::BAD_REQUEST);
    assert!(err.1.contains("Unknown user prompt action"));
}

#[test]
fn tool_approval_error_status_maps_not_found_and_everything_else() {
    assert_eq!(
        tool_approval_error_status("tool call not found"),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        tool_approval_error_status("approval already resolved"),
        StatusCode::BAD_REQUEST
    );
}

// ------------------------------------------------------------------
// Circuit-breaker resume observation + injection (#2901).
// ------------------------------------------------------------------
