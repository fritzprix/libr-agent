//! Paired-device seeding for the UI snapshot runner (#3768).
//!
//! The Devices tab renders its per-device controls (delegation switch,
//! max-mode select, workspace-root input, revoke button) only for rows in
//! `known_peers`, and no product surface inserts one without a real pairing:
//! the snapshot runner could only capture the empty device list. This
//! debug-only route inserts peer rows so a screen can seed devices before it
//! navigates:
//!
//! - `POST /api/e2e-control/devices/seed` `{peers: [{name, platform?,
//!   allowRemoteDelegation?, maxExecutionMode?, workspaceRoot?}]}` inserts up
//!   to 8 rows and replies `{nodeIds}`. Node IDs are deterministic (a stable
//!   hash of index + name), and re-seeding the same name replaces the row,
//!   so a repeated run cannot collide.
//!
//! Seeded peers are unreachable by design (no addresses), so the device rows
//! show the offline badge — the per-device controls still render. The whole
//! control plane is gated behind `#[cfg(debug_assertions)]` by `server/mod.rs`
//! and every route sits behind the capability guard like the others.

use std::convert::Infallible;
use std::time::{SystemTime, UNIX_EPOCH};

use sea_orm::ActiveValue::Set;
use serde::Deserialize;
use warp::http::StatusCode;

use crate::entity::known_peer;
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};

use super::handlers::{json_error, json_ok, JsonReply};

/// Upper bound for one seed call: a snapshot screen needs one or two rows,
/// and the bound keeps the route from becoming a bulk-insert endpoint.
const MAX_SEED_PEERS: usize = 8;

/// The execution modes the Devices tab offers (`ExecutionMode` strings).
const SEED_EXECUTION_MODES: [&str; 3] = ["normal", "yolo", "unsafe"];

/// Body for `POST /api/e2e-control/devices/seed`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedPeersBody {
    pub peers: Vec<SeedPeerBody>,
}

/// One peer to seed; every field except `name` has a default.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedPeerBody {
    pub name: Option<String>,
    pub platform: Option<String>,
    pub allow_remote_delegation: Option<bool>,
    pub max_execution_mode: Option<String>,
    pub workspace_root: Option<String>,
}

/// Validated seed inputs plus the deterministic node ID. Extracted as a pure
/// function so the body check is covered by unit tests (same pattern as
/// `plan_scheduled_task_create`).
#[derive(Debug, PartialEq, Eq)]
pub struct SeedPeerPlan {
    pub node_id: String,
    pub name: String,
    pub platform: String,
    pub allow_remote_delegation: bool,
    pub max_execution_mode: String,
    pub workspace_root: Option<String>,
}

/// Current Unix time in milliseconds.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Deterministic 64-hex-digit node ID from the peer index and name: FNV-1a
/// (stable across runs and platforms, no new dependency), zero-padded so the
/// string is always a valid 32-byte node ID.
fn seed_node_id(index: usize, name: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in format!("{index}:{name}").as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:064x}")
}

fn invalid(status: StatusCode, message: impl Into<String>) -> (StatusCode, String) {
    (status, message.into())
}

fn trimmed_field(
    value: Option<&String>,
    label: &str,
) -> Result<Option<String>, (StatusCode, String)> {
    match value
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        Some(trimmed) => Ok(Some(trimmed.to_string())),
        None => Err(invalid(
            StatusCode::BAD_REQUEST,
            format!("devices/seed requires a non-empty {label}"),
        )),
    }
}

/// Decide the seed from the request body: every peer needs a non-empty
/// `name`, at most 8 peers, and `maxExecutionMode` must be one of the three
/// modes the Devices tab offers. Defaults: `platform` "linux", delegation
/// allowed, mode "normal", no workspace root.
pub fn plan_seed_peers(body: &SeedPeersBody) -> Result<Vec<SeedPeerPlan>, (StatusCode, String)> {
    if body.peers.is_empty() {
        return Err(invalid(
            StatusCode::BAD_REQUEST,
            "devices/seed requires at least one peer",
        ));
    }
    if body.peers.len() > MAX_SEED_PEERS {
        return Err(invalid(
            StatusCode::BAD_REQUEST,
            format!("devices/seed accepts at most {MAX_SEED_PEERS} peers"),
        ));
    }
    let mut plans = Vec::with_capacity(body.peers.len());
    for (index, peer) in body.peers.iter().enumerate() {
        let name = trimmed_field(peer.name.as_ref(), "name")?.expect("trimmed_field rejects None");
        let platform = peer
            .platform
            .as_ref()
            .map(|platform| platform.trim())
            .filter(|platform| !platform.is_empty())
            .unwrap_or("linux")
            .to_string();
        let max_execution_mode = peer
            .max_execution_mode
            .as_deref()
            .map(str::trim)
            .filter(|mode| !mode.is_empty())
            .unwrap_or("normal")
            .to_string();
        if !SEED_EXECUTION_MODES.contains(&max_execution_mode.as_str()) {
            return Err(invalid(
                StatusCode::BAD_REQUEST,
                format!(
                    "devices/seed maxExecutionMode must be one of {:?}, got '{max_execution_mode}'",
                    SEED_EXECUTION_MODES
                ),
            ));
        }
        plans.push(SeedPeerPlan {
            node_id: seed_node_id(index, &name),
            name,
            platform,
            allow_remote_delegation: peer.allow_remote_delegation.unwrap_or(true),
            max_execution_mode,
            workspace_root: peer
                .workspace_root
                .as_ref()
                .map(|root| root.trim())
                .filter(|root| !root.is_empty())
                .map(str::to_string),
        });
    }
    Ok(plans)
}

/// `POST /api/e2e-control/devices/seed`: insert the body's peer rows and
/// reply `{nodeIds}`. Re-seeding a name replaces its row, so a repeated
/// run cannot collide on the primary key.
pub(crate) async fn handle_devices_seed(body: SeedPeersBody) -> Result<JsonReply, Infallible> {
    let plans = match plan_seed_peers(&body) {
        Ok(plans) => plans,
        Err((status, message)) => return Ok(json_error(status, message)),
    };
    let repo = SqliteKnownPeersRepository::new(crate::state::get_database_connection().clone());
    let now = now_ms();
    let mut node_ids = Vec::with_capacity(plans.len());
    for plan in &plans {
        // Idempotent re-seed: drop any row with the same deterministic ID
        // before inserting (a missing row deletes without error).
        if let Err(error) = repo.delete(&plan.node_id).await {
            return Ok(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("clearing the seeded device failed: {error}"),
            ));
        }
        if let Err(error) = repo
            .insert(known_peer::ActiveModel {
                node_id: Set(plan.node_id.clone()),
                name: Set(plan.name.clone()),
                platform: Set(plan.platform.clone()),
                last_known_addrs: Set("[]".to_string()),
                relay_url: Set(None),
                paired_at: Set(now),
                last_seen_at: Set(now),
                allow_remote_delegation: Set(plan.allow_remote_delegation),
                max_execution_mode: Set(plan.max_execution_mode.clone()),
                workspace_root: Set(plan.workspace_root.clone()),
            })
            .await
        {
            return Ok(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("seeding the device failed: {error}"),
            ));
        }
        node_ids.push(plan.node_id.clone());
    }
    Ok(json_ok(&serde_json::json!({ "nodeIds": node_ids })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(peers: Vec<serde_json::Value>) -> SeedPeersBody {
        serde_json::from_value(serde_json::json!({ "peers": peers })).unwrap()
    }

    #[test]
    fn plan_applies_defaults_to_a_minimal_peer() {
        let plans = plan_seed_peers(&body(vec![serde_json::json!({ "name": "CI Laptop" })]))
            .expect("minimal peer must plan");
        assert_eq!(plans.len(), 1);
        let plan = &plans[0];
        assert_eq!(plan.name, "CI Laptop");
        assert_eq!(plan.platform, "linux");
        assert!(plan.allow_remote_delegation);
        assert_eq!(plan.max_execution_mode, "normal");
        assert_eq!(plan.workspace_root, None);
        // A valid 64-hex-digit node ID.
        assert_eq!(plan.node_id.len(), 64);
        assert!(plan.node_id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn plan_keeps_explicit_values_and_trims() {
        let plans = plan_seed_peers(&body(vec![serde_json::json!({
            "name": " Office PC ",
            "platform": "windows",
            "allowRemoteDelegation": false,
            "maxExecutionMode": "yolo",
            "workspaceRoot": " /work ",
        })]))
        .expect("explicit peer must plan");
        let plan = &plans[0];
        assert_eq!(plan.name, "Office PC");
        assert_eq!(plan.platform, "windows");
        assert!(!plan.allow_remote_delegation);
        assert_eq!(plan.max_execution_mode, "yolo");
        assert_eq!(plan.workspace_root.as_deref(), Some("/work"));
    }

    #[test]
    fn plan_node_ids_are_deterministic_and_distinct() {
        let first = plan_seed_peers(&body(vec![serde_json::json!({ "name": "A" })]))
            .unwrap()
            .remove(0);
        let again = plan_seed_peers(&body(vec![serde_json::json!({ "name": "A" })]))
            .unwrap()
            .remove(0);
        let other = plan_seed_peers(&body(vec![serde_json::json!({ "name": "B" })]))
            .unwrap()
            .remove(0);
        assert_eq!(first.node_id, again.node_id);
        assert_ne!(first.node_id, other.node_id);
    }

    #[test]
    fn plan_rejects_invalid_bodies() {
        // Empty list.
        assert_eq!(
            plan_seed_peers(&body(vec![])).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        // Missing or blank name.
        for name in [serde_json::json!({}), serde_json::json!({ "name": "  " })] {
            assert_eq!(
                plan_seed_peers(&body(vec![name])).unwrap_err().0,
                StatusCode::BAD_REQUEST
            );
        }
        // Unknown execution mode.
        assert_eq!(
            plan_seed_peers(&body(vec![serde_json::json!({
                "name": "A", "maxExecutionMode": "turbo"
            })]))
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );
        // More than the cap.
        let peers: Vec<serde_json::Value> = (0..MAX_SEED_PEERS + 1)
            .map(|index| serde_json::json!({ "name": format!("P{index}") }))
            .collect();
        assert_eq!(
            plan_seed_peers(&body(peers)).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }
}
