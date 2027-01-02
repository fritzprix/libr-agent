//! Debug-only canned invoke responses (#3798).
//!
//! The startup warning toast (#3788) fires only from the mount-time invoke of
//! `get_startup_path_warnings`, and the UI snapshot runner's data dir is
//! classified safe, so the real command always returns `[]` and no screen
//! could capture the toast. The `respond:` runner step arms a canned payload
//! for a named command here; `safeInvoke` consumes one response before the
//! real invoke, which keeps the evidence deterministic on every OS runner.
//! Unlike `fail_invoke` (rejects with `times`), one armed response per
//! command is enough: the toast hook fires once per mount.
//!
//! The armed response also survives a page reload: the pre-reload mount can
//! consume it before the runner's `reload:` step lands (a race the slow
//! WebKitGTK/WebView2 runners lose), so `ui/reload` re-arms every response
//! `arm` has seen since the last `clear`. Without the re-arm the post-reload
//! mount would fall through to the real command and capture nothing.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use serde::Deserialize;
use serde_json::Value;
use warp::http::StatusCode;

use super::handlers::{json_error, json_ok, JsonReply};

fn store() -> &'static Mutex<HashMap<String, Value>> {
    static STORE: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Every response `arm` has inserted since the last `clear`, so a reload can
/// re-arm responses an earlier mount already consumed.
fn last_armed() -> &'static Mutex<HashMap<String, Value>> {
    static LAST: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Arm one canned response for `command`; `take` consumes it and `rearm_all`
/// restores it after a page reload.
pub(crate) fn arm(command: &str, response: Value) {
    store()
        .lock()
        .unwrap()
        .insert(command.to_string(), response.clone());
    last_armed()
        .lock()
        .unwrap()
        .insert(command.to_string(), response);
}

/// Consume the armed response for `command`; `None` when nothing is armed.
pub(crate) fn take(command: &str) -> Option<Value> {
    store().lock().unwrap().remove(command)
}

/// Re-arm every response seen since the last `clear` (called by `ui/reload`).
/// A response the current mount already consumed comes back, so the
/// post-reload mount sees it; an untouched one is simply re-inserted.
pub(crate) fn rearm_all() {
    let last = last_armed().lock().unwrap();
    let mut store = store().lock().unwrap();
    for (command, response) in last.iter() {
        store
            .entry(command.clone())
            .or_insert_with(|| response.clone());
    }
}

/// Clear every armed response (test isolation and the runner's per-screen reset).
pub(crate) fn clear() {
    store().lock().unwrap().clear();
    last_armed().lock().unwrap().clear();
}

#[derive(Debug, Deserialize)]
pub struct RespondInvokeBody {
    /// Backend command name (the Tauri invoke id) to respond to.
    pub command: String,
    /// Canned invoke result returned instead of running the command.
    pub response: Value,
}

/// Map a respond-invoke body to the `(command, response)` pair to arm. Kept
/// pure so the validation is covered by unit tests.
pub(crate) fn plan_respond_invoke(
    body: &RespondInvokeBody,
) -> Result<(String, Value), (StatusCode, String)> {
    let command = body.command.trim();
    if command.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "respond-invoke requires a command name".to_string(),
        ));
    }
    Ok((command.to_string(), body.response.clone()))
}

pub(crate) async fn handle_respond_invoke(
    body: RespondInvokeBody,
) -> Result<JsonReply, warp::Rejection> {
    let (command, response) = match plan_respond_invoke(&body) {
        Ok(planned) => planned,
        Err((status, error)) => return Ok(json_error(status, error)),
    };
    arm(&command, response.clone());
    Ok(json_ok(&serde_json::json!({
        "armed": { "command": command, "response": response }
    })))
}

/// DELETE /api/e2e-control/respond-invoke: drop every armed response. The UI
/// snapshot runner calls this at each screen start so a response armed by a
/// previous screen cannot leak into the next one.
pub(crate) async fn handle_respond_invoke_clear() -> Result<JsonReply, warp::Rejection> {
    clear();
    Ok(json_ok(&serde_json::json!({ "cleared": true })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn take_consumes_the_armed_response_once() {
        clear();
        let payload = json!([{"var": "LIBRAGENT_DATA_DIR", "reason": "shared_writable"}]);
        arm("demo_command", payload.clone());
        assert_eq!(take("demo_command"), Some(payload));
        assert_eq!(take("demo_command"), None);
        assert_eq!(take("other_command"), None);
        clear();
    }

    #[test]
    fn arm_replaces_a_previous_response_for_the_same_command() {
        clear();
        arm("demo_command", json!(1));
        arm("demo_command", json!(2));
        assert_eq!(take("demo_command"), Some(json!(2)));
        clear();
    }

    #[test]
    fn plan_rejects_a_blank_command() {
        let err = plan_respond_invoke(&RespondInvokeBody {
            command: "   ".to_string(),
            response: json!(null),
        })
        .unwrap_err();
        assert_eq!(err.0, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn rearm_all_restores_a_consumed_response_after_reload() {
        clear();
        let payload = json!([{"var": "LIBRAGENT_DATA_DIR", "reason": "shared_writable"}]);
        arm("demo_command", payload.clone());
        // The pre-reload mount consumes the armed response (the race the
        // slow runners lose), then the reload re-arms it for the next mount.
        assert_eq!(take("demo_command"), Some(payload.clone()));
        assert_eq!(take("demo_command"), None);
        rearm_all();
        assert_eq!(take("demo_command"), Some(payload));
        clear();
    }

    #[test]
    fn clear_drops_the_rearm_memory_too() {
        clear();
        arm("demo_command", json!(1));
        assert_eq!(take("demo_command"), Some(json!(1)));
        // The per-screen reset must not resurrect a previous screen's response.
        clear();
        rearm_all();
        assert_eq!(take("demo_command"), None);
    }
}
