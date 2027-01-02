//! Tests for #3661: the `listDevices` tool and `<nodeId>@<remoteSessionId>`
//! routing for spawn/check/message/stop.
//!
//! The roundtrip test uses the #3659 wire harness (two real endpoints in one
//! process, `FakeBackend` on the receiver) so the remote routing runs over a
//! real iroh connection exactly like production.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sea_orm::DatabaseConnection;
use serde_json::{json, Value};

use super::check_session;
use super::configs::list_agents_or_sessions;
use super::devices::{
    is_absolute_for_platform, list_devices, resolve_device_node, route_session_ref, SessionRefRoute,
};
use super::{message_to_session, spawn_session, stop_session};
use crate::entity::known_peer;
use crate::mcp::builtin::agent::AgentServer;
use crate::mcp::types::{MCPContent, MCPResult};
use crate::p2p::remote_session::testing::{
    insert_peer, migrated_db, pair, test_context, test_device,
};
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::{AssistantRepository, SqliteAssistantRepository};
use crate::state;

const CALLER: &str = "caller-3661";

fn result_text(result: &MCPResult) -> String {
    result
        .content
        .iter()
        .flatten()
        .filter_map(|item| match item {
            MCPContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn structured(result: &MCPResult) -> Value {
    result.structured_content.clone().unwrap_or(Value::Null)
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "libragent_3661_test_{tag}_{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// A server over a migrated database with no session manager — enough for
/// every path that resolves a device before touching the manager.
async fn server_for(tag: &str) -> (AgentServer, DatabaseConnection, PathBuf) {
    let dir = temp_dir(tag);
    let db = migrated_db(&dir, "caller").await;
    let server = AgentServer::new(CALLER.to_string(), Arc::new(db.clone()), None)
        .await
        .expect("server");
    (server, db, dir)
}

fn peer_model(node_id: &str, name: &str) -> known_peer::Model {
    known_peer::Model {
        node_id: node_id.to_string(),
        name: name.to_string(),
        platform: "linux".to_string(),
        last_known_addrs: "[]".to_string(),
        relay_url: None,
        paired_at: 0,
        last_seen_at: 0,
        allow_remote_delegation: false,
        max_execution_mode: "normal".to_string(),
        workspace_root: None,
    }
}

fn remote_id_of(remote_ref: &str) -> String {
    remote_ref.split('@').nth(1).unwrap_or_default().to_string()
}

// ---------------------------------------------------------------------------
// Pure routing and device resolution
// ---------------------------------------------------------------------------

#[test]
fn route_session_ref_classifies_references() {
    assert!(matches!(
        route_session_ref("0123456789"),
        SessionRefRoute::Local
    ));
    match route_session_ref("nodeabc@sess123") {
        SessionRefRoute::Remote(node_id, remote_id) => {
            assert_eq!(node_id, "nodeabc");
            assert_eq!(remote_id, "sess123");
        }
        other => panic!("expected a remote route, got {other:?}"),
    }
    assert!(matches!(
        route_session_ref("node@"),
        SessionRefRoute::Malformed
    ));
    assert!(matches!(
        route_session_ref("@sess"),
        SessionRefRoute::Malformed
    ));
    assert!(matches!(
        route_session_ref("a@b@c"),
        SessionRefRoute::Malformed
    ));
}

#[test]
fn resolve_device_node_matches_id_then_unique_name() {
    let peers = vec![peer_model("node-1", "alpha"), peer_model("node-2", "beta")];
    assert_eq!(
        resolve_device_node(&peers, "node-2").unwrap().node_id,
        "node-2"
    );
    assert_eq!(
        resolve_device_node(&peers, "alpha").unwrap().node_id,
        "node-1"
    );

    let unknown = resolve_device_node(&peers, "gamma").unwrap_err();
    assert!(unknown.contains("agent__listDevices"), "{unknown}");

    let ambiguous = vec![
        peer_model("node-3", "shared"),
        peer_model("node-4", "shared"),
    ];
    let err = resolve_device_node(&ambiguous, "shared").unwrap_err();
    assert!(err.contains("nodeId"), "{err}");
}

// ---------------------------------------------------------------------------
// listDevices
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_devices_reports_paired_peers_with_status() {
    let (server, db, dir) = server_for("list").await;
    insert_peer(&db, "node-aaaa", false, "normal", None, "linux").await;
    insert_peer(&db, "node-bbbb", true, "yolo", None, "linux").await;

    let result = list_devices(&server, json!({}))
        .await
        .expect("no internal error");
    assert_ne!(result.is_error, Some(true), "{}", result_text(&result));
    let devices = structured(&result)["devices"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(devices.len(), 2);
    let entry = devices
        .iter()
        .find(|device| device["nodeId"] == json!("node-aaaa"))
        .expect("node-aaaa entry");
    assert_eq!(entry["name"], json!("peer node-aaaa"));
    assert_eq!(entry["platform"], json!("linux"));
    // No live P2P endpoint knows these placeholder nodes, so both report
    // offline no matter which order the tests run in.
    assert_eq!(entry["online"], json!(false));
    // The model reads the visible text, so the table must carry the same
    // details as the structured payload (#3887).
    let text = result_text(&result);
    assert!(text.contains("peer node-aaaa"), "{}", text);
    assert!(text.contains("`node-aaaa`"), "{}", text);
    assert!(text.contains("linux"), "{}", text);
    assert!(text.contains("offline"), "{}", text);
    cleanup(&dir);
}

#[tokio::test]
async fn list_devices_reports_empty_state() {
    let (server, _db, dir) = server_for("list-empty").await;

    let result = list_devices(&server, json!({}))
        .await
        .expect("no internal error");
    assert_ne!(result.is_error, Some(true));
    assert_eq!(structured(&result)["devices"], json!([]));
    assert!(result_text(&result).contains("No paired devices"));
    cleanup(&dir);
}

// ---------------------------------------------------------------------------
// Remote spawn argument handling (no live service needed)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remote_spawn_with_unknown_device_returns_guidance() {
    let (server, _db, dir) = server_for("spawn-unknown").await;

    let result = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "no-such-device",
        }),
        CALLER,
    )
    .await
    .expect("the guidance is an MCPResult, not an Err");
    assert_eq!(result.is_error, Some(true));
    let text = result_text(&result);
    assert!(text.contains("no-such-device"), "{text}");
    assert!(text.contains("agent__listDevices"), "{text}");
    cleanup(&dir);
}

#[tokio::test]
async fn remote_spawn_rejects_caller_side_workspace_override() {
    let (server, db, dir) = server_for("spawn-workspace").await;
    insert_peer(&db, "node-dev", false, "normal", None, "linux").await;

    let result = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "node-dev",
            "workspaceOverride": "current",
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_eq!(result.is_error, Some(true));
    let text = result_text(&result);
    assert!(text.contains("absolute path"), "{text}");
    cleanup(&dir);
}

#[tokio::test]
async fn remote_spawn_rejects_fork() {
    let (server, db, dir) = server_for("spawn-fork").await;
    insert_peer(&db, "node-dev", false, "normal", None, "linux").await;

    let result = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "node-dev",
            "fork": true,
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_eq!(result.is_error, Some(true));
    assert!(result_text(&result).contains("fork"));
    cleanup(&dir);
}

#[tokio::test]
async fn local_spawn_without_device_keeps_current_behavior() {
    let (server, _db, dir) = server_for("local-unchanged").await;

    let outcome = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
        }),
        CALLER,
    )
    .await;
    // The test server has no session manager; the local path must still fail
    // the same way it did before remote routing existed.
    let err = outcome.expect_err("the local path returns Err without a manager");
    assert!(err.contains("AgentSessionManager"), "{err}");
    cleanup(&dir);
}

#[tokio::test]
async fn malformed_remote_reference_is_rejected() {
    let (server, _db, dir) = server_for("malformed").await;

    let result = check_session(&server, json!({ "sessionId": "bad@ref@ormat" }), CALLER)
        .await
        .expect("MCPResult");
    assert_eq!(result.is_error, Some(true));
    assert!(result_text(&result).contains("malformed"));
    cleanup(&dir);
}

#[tokio::test]
async fn unknown_node_reference_reports_not_paired() {
    let (server, _db, dir) = server_for("unknown-node").await;

    let result = stop_session(&server, json!({ "sessionId": "ghost@sess1" }), CALLER)
        .await
        .expect("MCPResult");
    assert_eq!(result.is_error, Some(true));
    let text = result_text(&result);
    assert!(text.contains("not paired"), "{text}");
    cleanup(&dir);
}

// ---------------------------------------------------------------------------
// Full roundtrip over a real paired pair (#3659 wire harness)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remote_session_roundtrip_spawn_check_message_stop() {
    let dir = temp_dir("roundtrip");
    // Device b: the receiver, serving the remote Session API over a fake
    // backend. Device a: the caller device whose service the handlers use.
    let db_b = migrated_db(&dir, "b").await;
    let (ctx_b, backend_b) = test_context(&db_b).await;
    let (service_b, _db_b) = test_device(&dir, "b", Some(ctx_b)).await;
    let (service_a, db_a) = test_device(&dir, "a", None).await;
    service_a.spawn_background();
    service_b.spawn_background();
    pair(&service_a, &service_b).await;
    SqliteKnownPeersRepository::new(db_b.clone())
        .update_permissions(service_a.node_id(), true, "yolo", None)
        .await
        .unwrap();

    // The handlers reach the running service through the global state. The
    // set is process-wide and ignored after the first call; this is the only
    // test that provides one.
    state::set_p2p_service(Arc::new(service_a));

    let server = AgentServer::new(CALLER.to_string(), Arc::new(db_a), None)
        .await
        .expect("server");
    let peer_node = service_b.node_id().to_string();

    // spawnSession(device=...) starts the session on the paired device and
    // returns the `<nodeId>@<remoteSessionId>` form.
    let spawned = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "remote work",
            "complexity": "normal",
            "device": peer_node,
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_ne!(spawned.is_error, Some(true), "{}", result_text(&spawned));
    let remote_ref = structured(&spawned)["sessionId"]
        .as_str()
        .expect("sessionId")
        .to_string();
    assert!(
        remote_ref.starts_with(&format!("{peer_node}@")),
        "{remote_ref}"
    );
    assert_eq!(*backend_b.spawn_count.lock().unwrap(), 1);

    // checkSession routes the reference to the remote status; the fake
    // backend's sessions are `idle`, which is wait-complete. The seeded
    // assistant reply must surface as the result (#3661 review G1.2).
    backend_b.seed_assistant_reply(&remote_id_of(&remote_ref), "remote work finished");
    let checked = check_session(
        &server,
        json!({ "sessionId": remote_ref, "wait": false }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_ne!(checked.is_error, Some(true), "{}", result_text(&checked));
    assert_eq!(structured(&checked)["status"], json!("idle"));
    assert!(result_text(&checked).contains(&remote_ref));
    assert!(
        result_text(&checked).contains("remote work finished"),
        "{}",
        result_text(&checked)
    );
    assert_eq!(
        structured(&checked)["result"],
        json!("remote work finished"),
        "{}",
        result_text(&checked)
    );

    // messageToSession delivers through the remote API.
    let messaged = message_to_session(
        &server,
        json!({
            "sessionId": remote_ref,
            "message": "keep going",
            "complexity": "normal",
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_ne!(messaged.is_error, Some(true), "{}", result_text(&messaged));
    assert_eq!(*backend_b.send_count.lock().unwrap(), 1);
    let remote_id = remote_id_of(&remote_ref);
    assert!(backend_b
        .messages
        .lock()
        .unwrap()
        .iter()
        .any(|(id, message)| *id == remote_id && message["content"][0]["text"] == "keep going"));

    // stopSession terminates the remote session.
    let stopped = stop_session(&server, json!({ "sessionId": remote_ref }), CALLER)
        .await
        .expect("MCPResult");
    assert_ne!(stopped.is_error, Some(true), "{}", result_text(&stopped));
    assert!(backend_b.terminated.lock().unwrap().contains(&remote_id));

    // Remote assistant discovery (#3887): `listAgents(type="configs",
    // device=...)` shows the receiver's assistants, and `spawnSession`
    // resolves a unique assistant name on the receiver.
    SqliteAssistantRepository::new(db_b.clone())
        .create_assistant(
            "uuid-b-1".to_string(),
            "Libr Assistant".to_string(),
            "{}".to_string(),
        )
        .await
        .expect("assistant insert");
    let configs = list_agents_or_sessions(
        &server,
        json!({ "type": "configs", "device": peer_node }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_ne!(configs.is_error, Some(true), "{}", result_text(&configs));
    assert!(result_text(&configs).contains("Libr Assistant"));
    assert!(result_text(&configs).contains("uuid-b-1"));

    let named = spawn_session(
        &server,
        json!({
            "task": "remote by name",
            "configId": "Libr Assistant",
            "complexity": "normal",
            "device": peer_node,
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_ne!(named.is_error, Some(true), "{}", result_text(&named));
    assert_eq!(*backend_b.spawn_count.lock().unwrap(), 2);
    assert_eq!(
        backend_b.last_assistant_id.lock().unwrap().as_deref(),
        Some("uuid-b-1")
    );

    // An unresolvable assistant name is refused by the receiver with a
    // discovery hint the caller can act on.
    let missing = spawn_session(
        &server,
        json!({
            "task": "no such assistant",
            "configId": "no-such-assistant",
            "complexity": "normal",
            "device": peer_node,
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_eq!(missing.is_error, Some(true), "{}", result_text(&missing));
    assert!(result_text(&missing).contains("agent__listAgents"));

    cleanup(&dir);
}

// ---------------------------------------------------------------------------
// Cross-OS workspace validation (#3661 review G1.3)
// ---------------------------------------------------------------------------

#[test]
fn is_absolute_for_platform_matches_target_os() {
    // Unix targets accept leading-slash paths only.
    assert!(is_absolute_for_platform("/home/alice/repo", "linux"));
    assert!(is_absolute_for_platform("/home/alice/repo", "macos"));
    assert!(!is_absolute_for_platform("C:\\Users\\alice\\repo", "linux"));
    assert!(!is_absolute_for_platform("repo", "linux"));
    // Windows targets accept drive and UNC paths, not leading slashes.
    assert!(is_absolute_for_platform(
        "C:\\Users\\alice\\repo",
        "windows"
    ));
    assert!(is_absolute_for_platform("C:/Users/alice/repo", "windows"));
    assert!(is_absolute_for_platform(
        "\\\\server\\share\\repo",
        "windows"
    ));
    assert!(!is_absolute_for_platform("/home/alice/repo", "windows"));
    assert!(!is_absolute_for_platform("repo", "windows"));
}

#[tokio::test]
async fn remote_spawn_workspace_override_follows_target_platform() {
    let (server, db, dir) = server_for("spawn-platform").await;
    insert_peer(&db, "node-win", false, "normal", None, "windows").await;
    insert_peer(&db, "node-unix", false, "normal", None, "linux").await;

    // A Windows drive path passes the absolute check on a Windows target;
    // the spawn then fails later on transport (no p2p service here), which
    // is not the workspace rejection we are testing.
    let win_path = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "node-win",
            "workspaceOverride": "C:\\Users\\alice\\repo",
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert!(
        !result_text(&win_path).contains("not an absolute path"),
        "{}",
        result_text(&win_path)
    );

    let unix_rejected = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "node-unix",
            "workspaceOverride": "C:\\Users\\alice\\repo",
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_eq!(unix_rejected.is_error, Some(true));
    assert!(
        result_text(&unix_rejected).contains("not an absolute path on the target device (linux)"),
        "{}",
        result_text(&unix_rejected)
    );

    let win_rejected = spawn_session(
        &server,
        json!({
            "configId": "test-assistant",
            "task": "do work",
            "complexity": "normal",
            "device": "node-win",
            "workspaceOverride": "/home/alice/repo",
        }),
        CALLER,
    )
    .await
    .expect("MCPResult");
    assert_eq!(win_rejected.is_error, Some(true));
    assert!(
        result_text(&win_rejected).contains("not an absolute path on the target device (windows)"),
        "{}",
        result_text(&win_rejected)
    );

    cleanup(&dir);
}
