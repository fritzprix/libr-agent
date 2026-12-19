//! Integration tests for async shell execution (`execute_shell_async`) (#2907).
//!
//! Exercises `WorkspaceServer::handle_spawn_process`, `waitForProcess` (polling
//! and blocking modes), `stopProcess`, and `readProcessOutput` in an isolated
//! scratch workspace across four scenarios:
//! 1. Immediate exit (exit 0)
//! 2. Command that runs past the first poll (`timeout: 0`) before finishing
//! 3. Non-zero exit (both immediate startup failure and delayed non-zero exit)
//! 4. Cancellation via `stopProcess`

use serde_json::json;
use std::sync::{Arc, Once};
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::mcp::builtin::workspace::WorkspaceServer;
use tauri_mcp_agent_lib::mcp::types::{MCPContent, MCPResult};
use tauri_mcp_agent_lib::session::SessionManager;
use tauri_mcp_agent_lib::{init_concurrency_gate, init_session_bus};
use tempfile::tempdir;

fn extract_text(result: &MCPResult) -> String {
    result
        .content
        .as_ref()
        .expect("text content expected")
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn ensure_runtime() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        init_session_bus(SessionBus::new());
        init_concurrency_gate(ConcurrencyGate::new(
            DEFAULT_MAX_ACTIVE_PROCESSES,
            DEFAULT_MAX_SUSPENDED_PROCESSES,
        ));
    });
}

fn build_workspace_server(base_dir: &std::path::Path, session_id: &str) -> WorkspaceServer {
    let session_manager =
        SessionManager::new_with_base_dir(base_dir.to_path_buf()).expect("session manager");
    WorkspaceServer::new(session_id.to_string(), Arc::new(session_manager))
}

#[cfg(unix)]
fn immediate_ok_cmd() -> &'static str {
    "printf 'async_immediate_ok\\n'"
}

#[cfg(windows)]
fn immediate_ok_cmd() -> &'static str {
    "Write-Output 'async_immediate_ok'"
}

#[cfg(unix)]
fn delayed_ok_cmd() -> &'static str {
    "sleep 3; printf 'async_after_poll\\n'"
}

#[cfg(windows)]
fn delayed_ok_cmd() -> &'static str {
    "Start-Sleep -Seconds 3; Write-Output 'async_after_poll'"
}

#[cfg(unix)]
fn immediate_fail_cmd() -> &'static str {
    "printf 'immediate_boom\\n' >&2; exit 42"
}

#[cfg(windows)]
fn immediate_fail_cmd() -> &'static str {
    "[Console]::Error.WriteLine('immediate_boom'); exit 42"
}

#[cfg(unix)]
fn delayed_fail_cmd() -> &'static str {
    "sleep 3; printf 'delayed_boom\\n' >&2; exit 7"
}

#[cfg(windows)]
fn delayed_fail_cmd() -> &'static str {
    "Start-Sleep -Seconds 3; [Console]::Error.WriteLine('delayed_boom'); exit 7"
}

#[cfg(unix)]
fn long_running_cmd() -> &'static str {
    "sleep 30"
}

#[cfg(windows)]
fn long_running_cmd() -> &'static str {
    "Start-Sleep -Seconds 30"
}

#[tokio::test]
async fn async_shell_command_exits_at_once_and_captures_stdout() {
    ensure_runtime();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "async-shell-immediate-ok";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let spawn = server
        .handle_spawn_process(json!({ "command": immediate_ok_cmd() }), session_id)
        .await
        .expect("spawnProcess should succeed");
    assert_eq!(spawn.is_error, Some(false));

    let data = spawn
        .structured_content
        .as_ref()
        .expect("spawn structured content");
    assert_eq!(data["mode"], "async");
    let process_id = data["process_id"].as_str().expect("process_id").to_string();

    let wait = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 10 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess should succeed");
    let wait_data = wait
        .structured_content
        .as_ref()
        .expect("wait structured content");
    assert_eq!(wait_data["status"], "finished");
    assert_eq!(wait_data["exit_code"], 0);

    let read = server
        .call_tool(
            "readProcessOutput",
            json!({ "processId": process_id, "stream": "stdout", "mode": "tail", "lines": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("readProcessOutput should succeed");
    assert!(
        extract_text(&read).contains("async_immediate_ok"),
        "expected stdout marker, got: {}",
        extract_text(&read)
    );
}

#[tokio::test]
async fn async_shell_command_runs_past_first_poll_then_finishes() {
    ensure_runtime();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "async-shell-past-first-poll";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let spawn = server
        .handle_spawn_process(json!({ "command": delayed_ok_cmd() }), session_id)
        .await
        .expect("spawnProcess should succeed");
    assert_eq!(spawn.is_error, Some(false));

    let process_id = spawn
        .structured_content
        .as_ref()
        .and_then(|d| d.get("process_id"))
        .and_then(|v| v.as_str())
        .expect("process_id")
        .to_string();

    // First poll (timeout: 0) must observe the process still running.
    let first_poll = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 0 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("first poll should succeed");
    let first_status = first_poll
        .structured_content
        .as_ref()
        .and_then(|d| d.get("status"))
        .and_then(|v| v.as_str())
        .expect("first poll status");
    assert!(
        matches!(first_status, "running" | "starting"),
        "expected process to still be active on first poll, got: {first_status}"
    );

    // Blocking wait settles once the command completes.
    let done = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess should succeed");
    let done_data = done
        .structured_content
        .as_ref()
        .expect("done structured content");
    assert_eq!(done_data["status"], "finished");
    assert_eq!(done_data["exit_code"], 0);

    let read = server
        .call_tool(
            "readProcessOutput",
            json!({ "processId": process_id, "stream": "stdout", "mode": "tail", "lines": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("readProcessOutput should succeed");
    assert!(
        extract_text(&read).contains("async_after_poll"),
        "expected delayed stdout marker, got: {}",
        extract_text(&read)
    );
}

#[tokio::test]
async fn async_shell_non_zero_exit_reports_failure_for_immediate_and_delayed_commands() {
    ensure_runtime();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "async-shell-non-zero";
    let server = build_workspace_server(temp_dir.path(), session_id);

    // Immediate non-zero exit: unconditionally assert the settled failure state and stderr.
    let immediate = server
        .handle_spawn_process(json!({ "command": immediate_fail_cmd() }), session_id)
        .await
        .expect("spawnProcess should return MCPResult");
    let imm_data = immediate
        .structured_content
        .as_ref()
        .expect("immediate structured content");
    let imm_pid = imm_data["process_id"]
        .as_str()
        .expect("immediate process_id")
        .to_string();

    let imm_wait = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": imm_pid, "timeout": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess should succeed");
    let imm_wait_data = imm_wait
        .structured_content
        .as_ref()
        .expect("immediate wait structured content");
    assert_eq!(imm_wait_data["status"], "failed");
    assert_eq!(imm_wait_data["exit_code"], 42);

    let imm_read = server
        .call_tool(
            "readProcessOutput",
            json!({ "processId": imm_pid, "stream": "stderr", "mode": "tail", "lines": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("readProcessOutput should succeed");
    assert!(
        extract_text(&imm_read).contains("immediate_boom"),
        "expected immediate stderr marker, got: {}",
        extract_text(&imm_read)
    );

    // Delayed non-zero exit passes the startup check, then fails with exit code 7.
    let delayed = server
        .handle_spawn_process(json!({ "command": delayed_fail_cmd() }), session_id)
        .await
        .expect("delayed spawnProcess should succeed");
    assert_eq!(delayed.is_error, Some(false));
    let delayed_pid = delayed
        .structured_content
        .as_ref()
        .and_then(|d| d.get("process_id"))
        .and_then(|v| v.as_str())
        .expect("delayed process_id")
        .to_string();

    let delayed_wait = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": delayed_pid, "timeout": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("delayed waitForProcess should succeed");
    let delayed_data = delayed_wait
        .structured_content
        .as_ref()
        .expect("delayed wait structured content");
    assert_eq!(delayed_data["status"], "failed");
    assert_eq!(delayed_data["exit_code"], 7);

    let read = server
        .call_tool(
            "readProcessOutput",
            json!({ "processId": delayed_pid, "stream": "stderr", "mode": "tail", "lines": 20 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("readProcessOutput should succeed");
    assert!(
        extract_text(&read).contains("delayed_boom"),
        "expected delayed stderr marker, got: {}",
        extract_text(&read)
    );
}

#[tokio::test]
async fn async_shell_cancel_via_stop_process_terminates_running_command() {
    ensure_runtime();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "async-shell-cancel";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let spawn = server
        .handle_spawn_process(json!({ "command": long_running_cmd() }), session_id)
        .await
        .expect("spawnProcess should succeed");
    assert_eq!(spawn.is_error, Some(false));

    let process_id = spawn
        .structured_content
        .as_ref()
        .and_then(|d| d.get("process_id"))
        .and_then(|v| v.as_str())
        .expect("process_id")
        .to_string();

    let poll = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 0 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("poll should succeed");
    let poll_status = poll
        .structured_content
        .as_ref()
        .and_then(|d| d.get("status"))
        .and_then(|v| v.as_str())
        .expect("poll status");
    assert!(
        matches!(poll_status, "running" | "starting"),
        "expected running status before stop, got: {poll_status}"
    );

    let stop = server
        .call_tool(
            "stopProcess",
            json!({ "processId": process_id }),
            Some(session_id.to_string()),
        )
        .await
        .expect("stopProcess should succeed");
    assert_eq!(stop.is_error, Some(false));

    let after_stop = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 5 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess after stop should succeed");
    let final_status = after_stop
        .structured_content
        .as_ref()
        .and_then(|d| d.get("status"))
        .and_then(|v| v.as_str())
        .expect("final status");
    assert_eq!(final_status, "killed");
}

// ─── #3538 G1.3: provider-slot seam of `waitForProcess` ─────────────────────
//
// A blocking wait holds no provider capacity: the seam releases the session's
// slot before it sleeps, so another session on the same provider can run LLM
// work. The finished fast path and polling mode (`timeout == 0`) never reach
// the release and keep the slot.

use std::collections::HashMap;
use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::state::AgentSession;
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode;
use tauri_mcp_agent_lib::repositories::{SessionMetadata, SessionStatus};
use tauri_mcp_agent_lib::{get_active_sessions, init_active_sessions};
use tokio::sync::RwLock;

fn ensure_active_sessions() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        init_active_sessions(Arc::new(RwLock::new(HashMap::new())));
    });
}

fn slot_test_metadata(id: &str) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: id.to_string(),
        name: Some(format!("session-{id}")),
        status: SessionStatus::Busy,
        model: "gpt-test".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: now,
        updated_at: now,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation: WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

/// Register a `Busy` session in the global active map that holds one provider
/// slot on a test-local gate.
async fn seed_slot_holder(session_id: &str) {
    let gate = ConcurrencyGate::new(2, 4);
    let permit = gate.acquire_llm_request("p1").await.expect("provider slot");
    let mut session = AgentSession::new(
        slot_test_metadata(session_id),
        Arc::new(ContextRegistry::new()),
        None,
    );
    session.provider_llm_permit = Some(permit);
    get_active_sessions()
        .write()
        .await
        .insert(session_id.to_string(), session);
}

async fn slot_held(session_id: &str) -> bool {
    let active = get_active_sessions();
    let active = active.read().await;
    active
        .get(session_id)
        .map(|s| s.provider_llm_permit.is_some())
        .unwrap_or(false)
}

async fn spawned_process_id(server: &WorkspaceServer, session_id: &str, command: &str) -> String {
    let spawn = server
        .handle_spawn_process(json!({ "command": command }), session_id)
        .await
        .expect("spawnProcess should succeed");
    assert_eq!(spawn.is_error, Some(false));
    spawn
        .structured_content
        .as_ref()
        .and_then(|d| d.get("process_id"))
        .and_then(|v| v.as_str())
        .expect("process_id")
        .to_string()
}

/// A blocking `waitForProcess` on a running process releases the session's
/// provider slot (#3538 G1.3).
#[tokio::test]
async fn blocking_wait_releases_provider_slot() {
    ensure_runtime();
    ensure_active_sessions();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "wait-slot-block";
    let server = build_workspace_server(temp_dir.path(), session_id);
    seed_slot_holder(session_id).await;
    assert!(
        slot_held(session_id).await,
        "the seeded session must hold a slot"
    );

    let process_id = spawned_process_id(&server, session_id, long_running_cmd()).await;

    // The process runs for 30s; the 2s blocking wait must time out through the
    // release path.
    let _wait = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 2 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess should return");

    assert!(
        !slot_held(session_id).await,
        "a blocking waitForProcess must release the provider slot (#3538)"
    );

    let stop = server
        .call_tool(
            "stopProcess",
            json!({ "processId": process_id }),
            Some(session_id.to_string()),
        )
        .await
        .expect("stopProcess should succeed");
    assert_eq!(stop.is_error, Some(false));
    get_active_sessions().write().await.remove(session_id);
}

/// The already-finished fast path keeps the provider slot (#3538 G1.3).
#[tokio::test]
async fn finished_wait_keeps_provider_slot() {
    ensure_runtime();
    ensure_active_sessions();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "wait-slot-keep";
    let server = build_workspace_server(temp_dir.path(), session_id);
    seed_slot_holder(session_id).await;

    let process_id = spawned_process_id(&server, session_id, immediate_ok_cmd()).await;

    // Poll (timeout: 0) until the process finished; polling never releases.
    let mut status = String::new();
    for _ in 0..50 {
        let poll = server
            .call_tool(
                "waitForProcess",
                json!({ "processId": process_id, "timeout": 0 }),
                Some(session_id.to_string()),
            )
            .await
            .expect("poll should succeed");
        status = poll
            .structured_content
            .as_ref()
            .and_then(|d| d.get("status"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if status == "finished" || status == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(
        matches!(status.as_str(), "finished" | "failed"),
        "process must settle, got: {status}"
    );

    let wait = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 10 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("waitForProcess should succeed");
    assert_eq!(
        wait.structured_content
            .as_ref()
            .and_then(|d| d.get("status")),
        Some(&serde_json::Value::String(status.clone())),
        "the wait must report the settled status"
    );

    assert!(
        slot_held(session_id).await,
        "the finished fast path must keep the provider slot (#3538)"
    );
    get_active_sessions().write().await.remove(session_id);
}

/// Polling mode (`timeout == 0`) keeps the provider slot (#3538 G1.3).
#[tokio::test]
async fn polling_wait_keeps_provider_slot() {
    ensure_runtime();
    ensure_active_sessions();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "wait-slot-poll";
    let server = build_workspace_server(temp_dir.path(), session_id);
    seed_slot_holder(session_id).await;

    let process_id = spawned_process_id(&server, session_id, long_running_cmd()).await;

    let poll = server
        .call_tool(
            "waitForProcess",
            json!({ "processId": process_id, "timeout": 0 }),
            Some(session_id.to_string()),
        )
        .await
        .expect("poll should succeed");
    let poll_status = poll
        .structured_content
        .as_ref()
        .and_then(|d| d.get("status"))
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    assert!(
        matches!(poll_status, "running" | "starting"),
        "expected a running status before the stop, got: {poll_status}"
    );

    assert!(
        slot_held(session_id).await,
        "polling mode must keep the provider slot (#3538)"
    );

    let stop = server
        .call_tool(
            "stopProcess",
            json!({ "processId": process_id }),
            Some(session_id.to_string()),
        )
        .await
        .expect("stopProcess should succeed");
    assert_eq!(stop.is_error, Some(false));
    get_active_sessions().write().await.remove(session_id);
}
