use std::convert::Infallible;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::AgentSessionManager;
use tauri_mcp_agent_lib::server::access_guard::handle_rejection;
use tauri_mcp_agent_lib::server::e2e_control::{
    capability_guard, e2e_control_guarded_routes_with_capability,
};
use warp::Filter;

pub(super) const TOKEN: &str = "0f2a8c5e1b7d4e9a8c6f3d2b1a0e9c8d7f6e5d4c3b2a1908";

pub(super) const LOOPBACK_HOST: &str = "127.0.0.1:3030";

pub(super) const LAN_HOST: &str = "192.168.1.100:3030";

pub(super) const LOOPBACK_PEER: &str = "127.0.0.1:54321";

pub(super) const LAN_PEER: &str = "192.168.1.100:54321";

pub(super) fn guarded(
    token: Option<&str>,
) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    let filter = capability_guard(token.map(str::to_string)).map(|| "ok");
    filter.recover(handle_rejection)
}

/// Manager filter that must never be extracted: every guard rejects
/// before route handlers run, so reaching it means exposure widened.
pub(super) fn forbidden_manager(
) -> impl Filter<Extract = (Arc<AgentSessionManager>,), Error = Infallible> + Clone {
    warp::any().map(|| -> Arc<AgentSessionManager> {
        panic!("agent manager extracted although a guard should have rejected")
    })
}

pub(super) fn production_chain(
) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    e2e_control_guarded_routes_with_capability(Some(TOKEN.to_string()), forbidden_manager())
        .recover(handle_rejection)
}

pub(super) fn disabled_production_chain(
) -> impl Filter<Extract = impl warp::Reply, Error = warp::Rejection> + Clone {
    e2e_control_guarded_routes_with_capability(None, forbidden_manager()).recover(handle_rejection)
}
