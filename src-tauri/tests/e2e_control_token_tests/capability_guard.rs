use tauri_mcp_agent_lib::server::e2e_control::{
    constant_time_eq, header_matches, E2E_CONTROL_HEADER,
};
use warp::http::HeaderMap;

use super::harness::{guarded, TOKEN};

#[test]
fn constant_time_eq_accepts_equal_and_rejects_unequal() {
    assert!(constant_time_eq(TOKEN, TOKEN));
    assert!(!constant_time_eq(TOKEN, "wrong"));
    assert!(!constant_time_eq(TOKEN, &TOKEN[..TOKEN.len() - 1]));
    assert!(!constant_time_eq("", TOKEN));
}

#[test]
fn header_matches_requires_exact_capability() {
    let mut headers = HeaderMap::new();
    headers.insert(E2E_CONTROL_HEADER, TOKEN.parse().unwrap());
    assert!(header_matches(&headers, TOKEN));
    assert!(!header_matches(&headers, "not-the-token"));
    assert!(!header_matches(&HeaderMap::new(), TOKEN));
}

#[tokio::test]
async fn disabled_control_plane_answers_404_even_with_a_token() {
    let filter = guarded(None);
    let res = warp::test::request()
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&filter)
        .await;
    assert_eq!(res.status(), 404);
}

#[tokio::test]
async fn correct_capability_header_is_accepted() {
    let res = warp::test::request()
        .header(E2E_CONTROL_HEADER, TOKEN)
        .reply(&guarded(Some(TOKEN)))
        .await;
    assert_eq!(res.status(), 200);
}

#[tokio::test]
async fn wrong_or_missing_capability_header_is_403() {
    let wrong = warp::test::request()
        .header(E2E_CONTROL_HEADER, "wrong-value")
        .reply(&guarded(Some(TOKEN)))
        .await;
    assert_eq!(wrong.status(), 403);

    let missing = warp::test::request().reply(&guarded(Some(TOKEN))).await;
    assert_eq!(missing.status(), 403);
}

// ------------------------------------------------------------------
// Production wiring: the exact chain `server/routes.rs` mounts.
// ------------------------------------------------------------------
