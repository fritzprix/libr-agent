//! Wait-condition parsing for the debug E2E UI control plane (#2902).
//!
//! Maps one harness wait string onto a UI or session state. Each condition is
//! an observation, never a verdict.

use warp::http::StatusCode;
/// A UI/session state the harness can wait on. Each condition is an
/// observation, never a verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitCondition {
    SessionIdle,
    PromptPending,
    ApprovalPending,
    CircuitBreakPending,
    DialogOpen,
}

pub fn parse_wait_condition(raw: &str) -> Result<WaitCondition, (StatusCode, String)> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "session-idle" => Ok(WaitCondition::SessionIdle),
        "prompt-pending" => Ok(WaitCondition::PromptPending),
        "approval-pending" => Ok(WaitCondition::ApprovalPending),
        "circuit-break-pending" => Ok(WaitCondition::CircuitBreakPending),
        "dialog-open" => Ok(WaitCondition::DialogOpen),
        other => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unknown condition '{other}'; supported: session-idle, prompt-pending, approval-pending, circuit-break-pending, dialog-open"
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_conditions_parse() {
        assert_eq!(
            parse_wait_condition("session-idle").unwrap(),
            WaitCondition::SessionIdle
        );
        assert_eq!(
            parse_wait_condition(" Dialog-Open ").unwrap(),
            WaitCondition::DialogOpen
        );
        assert!(parse_wait_condition("session-busy").is_err());
    }
}
