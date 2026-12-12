use tauri_mcp_agent_lib::e2e_picker::PickerOverride;
use tauri_mcp_agent_lib::server::e2e_control::{
    plan_picker_override, PickerBody, E2E_CONTROL_HEADER,
};
use warp::http::StatusCode;

use super::harness::{production_chain, LAN_HOST, LAN_PEER, LOOPBACK_HOST, LOOPBACK_PEER, TOKEN};

/// `e2e_picker::OVERRIDE` is a process-wide singleton, so every test in
/// this file that arms or takes through the picker routes must hold this
/// lock for its whole arm→take sequence; cargo runs `#[tokio::test]`s in
/// parallel within one binary (#2929 G2.1).
static PICKER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock_picker_store() -> std::sync::MutexGuard<'static, ()> {
    PICKER_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[tokio::test]
async fn picker_route_requires_the_full_guard_chain() {
    let _store = lock_picker_store();
    // No capability → 403 through the production chain.
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .json(&serde_json::json!({"path": "/tmp/whatever"}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);

    // LAN Host → 403 even with a valid token (pins access_guard).
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({"cancel": true}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);

    // LAN peer → 403 even with a loopback Host and valid token.
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LAN_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({"cancel": true}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn picker_route_arms_override_and_rejects_empty_body() {
    let _store = lock_picker_store();
    // Drain anything a test from an earlier run or another thread left
    // behind; we hold the lock, so nothing can arm until we are done.
    let _ = tauri_mcp_agent_lib::e2e_picker::take_picker_override();

    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({"path": "/tmp/e2e-picked.bin"}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 200);
    assert_eq!(
        tauri_mcp_agent_lib::e2e_picker::take_picker_override(),
        Some(PickerOverride::Path {
            path: "/tmp/e2e-picked.bin".to_string()
        })
    );

    // A rejected body must not arm anything (same test: the global store
    // is process-wide, so these assertions stay sequential here).
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 400);
    assert!(tauri_mcp_agent_lib::e2e_picker::take_picker_override().is_none());
}

// ------------------------------------------------------------------
// Window control (#2903 AC2).
// ------------------------------------------------------------------

#[test]
fn plan_picker_override_accepts_exactly_one_choice() {
    let body = PickerBody {
        path: Some("/tmp/x".to_string()),
        cancel: None,
    };
    assert_eq!(
        plan_picker_override(&body).unwrap(),
        PickerOverride::Path {
            path: "/tmp/x".to_string()
        }
    );

    let body = PickerBody {
        path: None,
        cancel: Some(true),
    };
    assert_eq!(plan_picker_override(&body).unwrap(), PickerOverride::Cancel);

    let both = PickerBody {
        path: Some("/tmp/x".to_string()),
        cancel: Some(true),
    };
    assert_eq!(
        plan_picker_override(&both).unwrap_err().0,
        StatusCode::BAD_REQUEST
    );

    let neither = PickerBody {
        path: None,
        cancel: None,
    };
    assert_eq!(
        plan_picker_override(&neither).unwrap_err().0,
        StatusCode::BAD_REQUEST
    );

    let blank = PickerBody {
        path: Some("  ".to_string()),
        cancel: None,
    };
    assert_eq!(
        plan_picker_override(&blank).unwrap_err().0,
        StatusCode::BAD_REQUEST
    );
}

// ------------------------------------------------------------------
// Handler decisions (pure functions the HTTP handlers delegate to).
// ------------------------------------------------------------------

#[tokio::test]
async fn picker_arm_and_take_consumes_path_and_cancel_once() {
    let _store = lock_picker_store();
    // Drain anything a test from an earlier run or another thread left
    // behind; we hold the lock, so nothing can arm until we are done.
    let _ = tauri_mcp_agent_lib::e2e_picker::take_picker_override();
    let chain = production_chain();

    // Missing token on /picker/take is rejected.
    let unauth = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker/take")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .reply(&chain)
        .await;
    assert_eq!(unauth.status(), 403);

    // Arm path -> consume -> returns path; second consume is null.
    let arm_path = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({ "path": "/tmp/e2e-picker-probe.txt" }))
        .reply(&chain)
        .await;
    assert_eq!(arm_path.status(), 200);

    let take_path = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker/take")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&chain)
        .await;
    assert_eq!(take_path.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(take_path.body()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "override": { "action": "path", "path": "/tmp/e2e-picker-probe.txt" } })
    );

    // Arm cancel -> consume -> returns cancel; next consume is null.
    let arm_cancel = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({ "cancel": true }))
        .reply(&chain)
        .await;
    assert_eq!(arm_cancel.status(), 200);

    let take_cancel = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker/take")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&chain)
        .await;
    assert_eq!(take_cancel.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(take_cancel.body()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "override": { "action": "cancel" } })
    );

    let take_empty = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/picker/take")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&chain)
        .await;
    assert_eq!(take_empty.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(take_empty.body()).unwrap();
    assert_eq!(body, serde_json::json!({ "override": null }));
}

// ------------------------------------------------------------------
// UI automation routes (#2902): screenshot, navigate, elements, input,
// restart, wait.
// ------------------------------------------------------------------
