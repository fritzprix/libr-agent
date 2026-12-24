//! `POST /api/e2e-control/devices/seed` route tests (#3768).
//!
//! The guard pins mirror the other route tests; the happy path proves the
//! seeded rows land in the same `known_peers` table the Devices tab reads
//! through `list_devices`, and that re-seeding replaces instead of colliding.

use tauri_mcp_agent_lib::repositories::{KnownPeersRepository, SqliteKnownPeersRepository};
use tauri_mcp_agent_lib::server::e2e_control::E2E_CONTROL_HEADER;
use tauri_mcp_agent_lib::set_database_connection;

use super::common;
use super::harness::{production_chain, LAN_HOST, LAN_PEER, LOOPBACK_HOST, LOOPBACK_PEER, TOKEN};

fn seed_body(peers: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "peers": peers })
}

#[tokio::test]
async fn seed_route_requires_the_full_guard_chain() {
    // Missing capability → 403 through the production chain.
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/devices/seed")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .json(&seed_body(serde_json::json!([{ "name": "CI Laptop" }])))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);

    // LAN Host → 403 even with a valid token (pins access_guard).
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/devices/seed")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LAN_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&seed_body(serde_json::json!([{ "name": "CI Laptop" }])))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);

    // LAN peer → 403 even with a loopback Host and valid token.
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/devices/seed")
        .remote_addr(LAN_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&seed_body(serde_json::json!([{ "name": "CI Laptop" }])))
        .reply(&production_chain())
        .await;
    assert_eq!(res.status(), 403);
}

#[tokio::test]
async fn seed_route_rejects_invalid_bodies_with_400() {
    // The handler validates before touching the database, so these run
    // without initializing the process-global connection.
    for body in [
        serde_json::json!({}),
        seed_body(serde_json::json!([])),
        seed_body(serde_json::json!([{ "name": "  " }])),
        seed_body(serde_json::json!([{ "name": "A", "maxExecutionMode": "turbo" }])),
    ] {
        let res = warp::test::request()
            .method("POST")
            .path("/api/e2e-control/devices/seed")
            .remote_addr(LOOPBACK_PEER.parse().unwrap())
            .header("host", LOOPBACK_HOST)
            .header(E2E_CONTROL_HEADER, TOKEN)
            .json(&body)
            .reply(&production_chain())
            .await;
        assert_eq!(res.status(), 400, "body {body} must be rejected");
    }
}

#[tokio::test]
async fn seed_route_inserts_readable_rows_and_replaces_on_rerun() {
    let db = common::setup_test_db_with_migrations().await;
    set_database_connection(db.clone());

    let seed = serde_json::json!([
        {
            "name": "CI Laptop",
            "platform": "linux",
            "maxExecutionMode": "normal",
            "workspaceRoot": "/ci/work"
        }
    ]);
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/devices/seed")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&seed_body(seed.clone()))
        .reply(&production_chain())
        .await;
    assert_eq!(
        res.status(),
        200,
        "seed failed: {}",
        String::from_utf8_lossy(res.body())
    );
    let reply: serde_json::Value = serde_json::from_slice(res.body()).unwrap();
    let node_ids = reply["nodeIds"].as_array().expect("nodeIds list");
    assert_eq!(node_ids.len(), 1);
    let node_id = node_ids[0].as_str().expect("node id string");
    assert_eq!(node_id.len(), 64);

    // The row is readable through the repository the Devices tab lists with.
    let repo = SqliteKnownPeersRepository::new(db.clone());
    let peers = repo.list().await.expect("list peers");
    assert_eq!(peers.len(), 1);
    let peer = &peers[0];
    assert_eq!(peer.node_id, node_id);
    assert_eq!(peer.name, "CI Laptop");
    assert_eq!(peer.platform, "linux");
    assert_eq!(peer.max_execution_mode, "normal");
    assert!(peer.allow_remote_delegation);
    assert_eq!(peer.workspace_root.as_deref(), Some("/ci/work"));
    assert_eq!(peer.last_known_addrs, "[]");

    // Re-seeding the same name replaces the row: still one row, same ID.
    let res = warp::test::request()
        .method("POST")
        .path("/api/e2e-control/devices/seed")
        .remote_addr(LOOPBACK_PEER.parse().unwrap())
        .header("host", LOOPBACK_HOST)
        .header(E2E_CONTROL_HEADER, TOKEN)
        .json(&seed_body(seed))
        .reply(&production_chain())
        .await;
    assert_eq!(
        res.status(),
        200,
        "re-seed failed: {}",
        String::from_utf8_lossy(res.body())
    );
    let peers = repo.list().await.expect("list peers after re-seed");
    assert_eq!(peers.len(), 1, "re-seeding must replace, not duplicate");
    assert_eq!(peers[0].node_id, node_id);
}
