use tauri_mcp_agent_lib::server::e2e_control::E2E_CONTROL_HEADER;

use super::harness::{production_chain, LAN_HOST, LAN_PEER, LOOPBACK_HOST, LOOPBACK_PEER, TOKEN};

#[tokio::test]
async fn status_route_passes_with_loopback_host_loopback_peer_and_token() {
    let res = warp::test::request()
        .method("GET")
        .path("/api/e2e-control/status")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = serde_json::from_slice(res.body()).unwrap();
    assert_eq!(body["enabled"], true);
    assert!(body["buildSha"].is_string());
    assert!(body["buildDirty"].is_boolean());
}

#[tokio::test]
async fn lan_host_header_is_rejected_even_with_valid_token() {
    // Pins `access_guard(false)` in the production chain: a LAN Host must
    // fail regardless of any server-wide expose flag.
    let res = warp::test::request()
        .method("GET")
        .path("/api/e2e-control/status")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn non_loopback_peer_is_rejected_even_with_valid_token() {
    // Pins `loopback_peer_guard()` in the production chain.
    let res = warp::test::request()
        .method("GET")
        .path("/api/e2e-control/status")
        .remote_addr(LAN_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn missing_capability_header_is_rejected_through_full_chain() {
    let res = warp::test::request()
        .method("GET")
        .path("/api/e2e-control/status")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn lan_host_rejects_mutating_routes_before_manager_extraction() {
    // POST routes extract the agent manager; the Host guard must reject
    // before that extraction (the forbidden manager filter would panic).
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/sessions/sess-1/user-prompts")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({"requestId": "r", "action": "cancel"}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);

    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/sessions/sess-1/tool-approvals")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&serde_json::json!({"toolCallId": "t", "approved": true}))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

// ------------------------------------------------------------------
// Picker override route (#2903).
// ------------------------------------------------------------------

#[tokio::test]
async fn lan_host_rejects_circuit_break_resume_before_manager_extraction() {
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/sessions/sess-1/circuit-break-resume")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn missing_token_rejects_circuit_break_resume() {
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/sessions/sess-1/circuit-break-resume")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}
