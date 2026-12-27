//! Debug-only invoke-delay injection (#3825).
//!
//! In-flight windows — the session hydration overlay between mounting
//! `/agent/:id` and `openAgentSession` resolving — pass too fast to capture:
//! every other per-invoke primitive resolves immediately (`fail:` rejects,
//! `respond:` answers). The `invokeDelay:` runner step arms a pending window
//! for a named command here; `safeInvoke` consumes one and waits before the
//! real invoke, which keeps the in-flight state deterministic on every OS
//! runner.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use warp::http::StatusCode;

use super::handlers::{json_error, json_ok, JsonReply};

fn store() -> &'static Mutex<HashMap<String, (u64, u32)>> {
    static STORE: OnceLock<Mutex<HashMap<String, (u64, u32)>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Arm `times` pending windows of `ms` milliseconds for `command`; each
/// `take` consumes one and returns its delay.
pub(crate) fn arm(command: &str, ms: u64, times: u32) {
    let mut counts = store().lock().unwrap();
    let entry = counts.entry(command.to_string()).or_insert((ms, 0));
    entry.0 = ms;
    entry.1 += times;
}

/// Consume one armed delay for `command`; `None` when nothing is armed.
pub(crate) fn take(command: &str) -> Option<u64> {
    let mut counts = store().lock().unwrap();
    let Some((ms, remaining)) = counts.get_mut(command) else {
        return None;
    };
    if *remaining == 0 {
        return None;
    }
    *remaining -= 1;
    let ms = *ms;
    if *remaining == 0 {
        counts.remove(command);
    }
    Some(ms)
}

/// Clear every armed delay (test isolation and the runner's per-screen reset).
pub(crate) fn clear() {
    store().lock().unwrap().clear();
}

#[derive(Debug, Deserialize)]
pub struct InvokeDelayBody {
    /// Backend command name (the Tauri invoke id) to delay.
    pub command: String,
    /// How long each armed invoke stays pending, in milliseconds.
    pub ms: u64,
    /// How many invokes to arm; defaults to one.
    #[serde(default)]
    pub times: Option<u32>,
}

/// Map an invoke-delay body to the `(command, ms, times)` pair to arm. Kept
/// pure so the validation is covered by unit tests.
pub(crate) fn plan_invoke_delay(
    body: &InvokeDelayBody,
) -> Result<(String, u64, u32), (StatusCode, String)> {
    let command = body.command.trim();
    if command.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "invoke-delay requires a command name".to_string(),
        ));
    }
    if body.ms == 0 {
        return Err((
            StatusCode::BAD_REQUEST,
            "invoke-delay requires a positive ms".to_string(),
        ));
    }
    Ok((command.to_string(), body.ms, body.times.unwrap_or(1).max(1)))
}

pub(crate) async fn handle_invoke_delay(
    body: InvokeDelayBody,
) -> Result<JsonReply, warp::Rejection> {
    let (command, ms, times) = match plan_invoke_delay(&body) {
        Ok(planned) => planned,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    arm(&command, ms, times);
    // #3825: trace arm/clear so a runner timeout can be diagnosed from
    // app.log (was the delay armed at all, and when did it vanish?).
    log::info!("[e2e-control] invoke-delay armed: {command} {ms}ms x{times}");
    Ok(json_ok(&serde_json::json!({
        "armed": { "command": command, "ms": ms, "times": times }
    })))
}

/// DELETE /api/e2e-control/invoke-delay: drop every armed delay. The UI
/// snapshot runner calls this at each screen start so a delay armed by a
/// screen that never reached its capture cannot leak into the next one.
pub(crate) async fn handle_invoke_delay_clear() -> Result<JsonReply, warp::Rejection> {
    clear();
    // #3825: see the arm trace above — a clear right after an arm explains a
    // delay that never reaches its invoke.
    log::info!("[e2e-control] invoke-delay cleared");
    Ok(json_ok(&serde_json::json!({ "cleared": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_consumes_one_armed_delay_per_call() {
        clear();
        arm("demo_command", 250, 2);
        assert_eq!(take("demo_command"), Some(250));
        assert_eq!(take("demo_command"), Some(250));
        assert_eq!(take("demo_command"), None);
        assert_eq!(take("other_command"), None);
        clear();
    }

    #[test]
    fn take_without_arm_is_none() {
        clear();
        assert_eq!(take("never_armed_command"), None);
    }

    #[test]
    fn plan_rejects_blank_command_and_zero_ms() {
        let err = plan_invoke_delay(&InvokeDelayBody {
            command: "   ".to_string(),
            ms: 100,
            times: None,
        })
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
        let err = plan_invoke_delay(&InvokeDelayBody {
            command: "demo".to_string(),
            ms: 0,
            times: None,
        })
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn plan_defaults_to_one_and_clamps_zero() {
        assert_eq!(
            plan_invoke_delay(&InvokeDelayBody {
                command: "demo".to_string(),
                ms: 300,
                times: None,
            })
            .unwrap(),
            ("demo".to_string(), 300, 1),
        );
        assert_eq!(
            plan_invoke_delay(&InvokeDelayBody {
                command: "demo".to_string(),
                ms: 300,
                times: Some(0),
            })
            .unwrap(),
            ("demo".to_string(), 300, 1),
        );
    }
}
