//! Stop-hook tests for the workflow `finish` module (#3678), extracted from
//! `tests.rs` unchanged: hook-outcome evaluation, settle-stub selection, and
//! the stable StopFailure error-type labels (#3007).

use super::stop_hook::{evaluate_stop_hook_outcome, settle_stub_event, StopHookTransition};
use super::*;
use crate::agent::llm::types::AgentRuntimeErrorType;

#[test]
fn settle_stub_event_picks_stop_for_top_level_session() {
    assert_eq!(
        settle_stub_event(None),
        crate::services::hooks::HookEvent::Stop
    );
}

#[test]
fn settle_stub_event_picks_subagent_stop_when_parent_set() {
    assert_eq!(
        settle_stub_event(Some("parent-session")),
        crate::services::hooks::HookEvent::SubagentStop
    );
}

#[test]
fn evaluate_stop_hook_outcome_continues_up_to_cap_then_settles() {
    use crate::services::hooks::{
        clear_hook_context, take_turn_hook_context, HookDecision, HookDispatchResult, HookEvent,
        MAX_STOP_HOOK_CONTINUATIONS,
    };

    let sid = "finish-stop-hook-cap-test";
    clear_hook_context(sid);

    for i in 1..=MAX_STOP_HOOK_CONTINUATIONS {
        let cont = evaluate_stop_hook_outcome(
            sid,
            HookEvent::Stop,
            HookDispatchResult {
                additional_context: vec![],
                decision: Some(HookDecision::Block),
                reason: Some(format!("keep going #{i}")),
                updated_input: None,
                stop_reason: None,
                stops_processing: false,
                display_content: None,
            },
        );
        assert_eq!(
            cont,
            StopHookTransition::Continue,
            "continuation #{i} must be allowed"
        );
        let ctx = take_turn_hook_context(sid).expect("feedback queued");
        assert!(ctx.contains(&format!("keep going #{i}")));
    }

    // Next block exceeds MAX_STOP_HOOK_CONTINUATIONS -> must settle to Idle.
    let over_cap = evaluate_stop_hook_outcome(
        sid,
        HookEvent::Stop,
        HookDispatchResult {
            additional_context: vec![],
            decision: Some(HookDecision::Block),
            reason: Some("one too many".to_string()),
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        },
    );
    assert_eq!(
        over_cap,
        StopHookTransition::Settle,
        "must not continue past MAX_STOP_HOOK_CONTINUATIONS"
    );
    assert!(take_turn_hook_context(sid).is_none());
    clear_hook_context(sid);
}
#[test]
fn stop_hook_continue_false_settles_with_user_visible_reason_even_with_block() {
    use crate::services::hooks::{
        clear_hook_context, take_turn_hook_context, HookDecision, HookDispatchResult, HookEvent,
    };

    let sid = "finish-stop-hook-stop-test";
    clear_hook_context(sid);
    let transition = evaluate_stop_hook_outcome(
        sid,
        HookEvent::Stop,
        HookDispatchResult {
            additional_context: vec![],
            decision: Some(HookDecision::Block),
            reason: Some("keep going".to_string()),
            updated_input: None,
            stop_reason: Some("budget exhausted".to_string()),
            stops_processing: true,
            display_content: None,
        },
    );
    assert_eq!(
        transition,
        StopHookTransition::StoppedByHook("budget exhausted".to_string()),
        "continue:false must settle the turn and surface stopReason"
    );
    assert!(
        take_turn_hook_context(sid).is_none(),
        "a stopped turn must not queue continuation feedback"
    );
    assert_eq!(
        crate::services::hooks::stop_hook_continuation_count(sid),
        0,
        "stopping must not consume the continuation budget"
    );
    clear_hook_context(sid);
}

#[test]
fn stop_failure_error_type_labels_are_stable() {
    // #3007: `StopFailure` matchers compare against these labels, so
    // renames are a breaking change for plugin configs.
    assert_eq!(
        error_type_label(&AgentRuntimeErrorType::RateLimitError),
        "rate_limit"
    );
    assert_eq!(
        error_type_label(&AgentRuntimeErrorType::AuthenticationError),
        "authentication"
    );
    assert_eq!(
        error_type_label(&AgentRuntimeErrorType::ContextLimitError),
        "context_limit"
    );
    assert_eq!(error_type_label(&AgentRuntimeErrorType::McpError), "mcp");
    assert_eq!(
        error_type_label(&AgentRuntimeErrorType::EmptySelectionError),
        "empty_selection"
    );
}
