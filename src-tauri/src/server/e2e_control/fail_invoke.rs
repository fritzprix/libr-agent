//! Debug-only invoke-failure injection (#3604).
//!
//! Failure toasts fire only from a rejected Tauri invoke (`agent_inject_messages`
//! on send, `agent_cancel_pending_prompt` on queue cancel), so a UI snapshot
//! screen could never produce them: no step could make a backend command reject.
//! The `fail:` runner step arms the next N rejects of a named command here;
//! `safeInvoke` consumes one reject before the real invoke, which keeps the
//! failure deterministic on every OS runner.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use warp::http::StatusCode;

use super::handlers::{json_error, json_ok, JsonReply};

fn store() -> &'static Mutex<HashMap<String, u32>> {
    static STORE: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Arm `times` rejects for `command`; each `take` consumes one.
pub(crate) fn arm(command: &str, times: u32) {
    *store()
        .lock()
        .unwrap()
        .entry(command.to_string())
        .or_insert(0) += times;
}

/// Consume one armed reject for `command`; `false` when none is armed.
pub(crate) fn take(command: &str) -> bool {
    let mut counts = store().lock().unwrap();
    let Some(remaining) = counts.get_mut(command) else {
        return false;
    };
    if *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    if *remaining == 0 {
        counts.remove(command);
    }
    true
}

/// Clear every armed reject (test isolation and the runner's per-screen reset).
pub(crate) fn clear() {
    store().lock().unwrap().clear();
}

#[derive(Debug, Deserialize)]
pub struct FailInvokeBody {
    /// Backend command name (the Tauri invoke id) to fail.
    pub command: String,
    /// How many rejects to arm; defaults to one.
    #[serde(default)]
    pub times: Option<u32>,
}

/// Map a fail-invoke body to the `(command, times)` pair to arm. Kept pure so
/// the validation is covered by unit tests.
pub(crate) fn plan_fail_invoke(
    body: &FailInvokeBody,
) -> Result<(String, u32), (StatusCode, String)> {
    let command = body.command.trim();
    if command.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "fail-invoke requires a command name".to_string(),
        ));
    }
    Ok((command.to_string(), body.times.unwrap_or(1).max(1)))
}

pub(crate) async fn handle_fail_invoke(body: FailInvokeBody) -> Result<JsonReply, warp::Rejection> {
    let (command, times) = match plan_fail_invoke(&body) {
        Ok(planned) => planned,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    arm(&command, times);
    Ok(json_ok(&serde_json::json!({
        "armed": { "command": command, "times": times }
    })))
}

/// DELETE /api/e2e-control/fail-invoke: drop every armed reject. The UI
/// snapshot runner calls this at each screen start so a reject armed by a
/// screen that never reached its send step cannot leak into the next one.
pub(crate) async fn handle_fail_invoke_clear() -> Result<JsonReply, warp::Rejection> {
    clear();
    Ok(json_ok(&serde_json::json!({ "cleared": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_consumes_one_armed_reject_per_call() {
        clear();
        arm("demo_command", 2);
        assert!(take("demo_command"));
        assert!(take("demo_command"));
        assert!(!take("demo_command"));
        assert!(!take("other_command"));
        clear();
    }

    #[test]
    fn take_without_arm_is_false() {
        clear();
        assert!(!take("never_armed_command"));
    }

    #[test]
    fn plan_rejects_a_blank_command() {
        let err = plan_fail_invoke(&FailInvokeBody {
            command: "   ".to_string(),
            times: None,
        })
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn plan_defaults_to_one_reject_and_clamps_zero() {
        assert_eq!(
            plan_fail_invoke(&FailInvokeBody {
                command: "demo".to_string(),
                times: None,
            })
            .unwrap(),
            ("demo".to_string(), 1),
        );
        assert_eq!(
            plan_fail_invoke(&FailInvokeBody {
                command: "demo".to_string(),
                times: Some(0),
            })
            .unwrap(),
            ("demo".to_string(), 1),
        );
        assert_eq!(
            plan_fail_invoke(&FailInvokeBody {
                command: "  demo  ".to_string(),
                times: Some(3),
            })
            .unwrap(),
            ("demo".to_string(), 3),
        );
    }
}
