//! Tauri commands for the Devices tab (#3660).
//!
//! Thin wrappers over the #3658 pairing service (`crate::p2p`) and the
//! #3658/#3659 `known_peers` repository: pairing tickets, the device list
//! with a live online probe, per-peer remote Session API permissions,
//! revoke, and the `p2p.customRelayUrl` / `p2p.lanOnly` relay settings.

use crate::entity::known_peer;
use crate::execution_mode::ExecutionMode;
use crate::p2p::{
    model_settings_import::{self, ApplySummary, ModelSettingsPreview},
    P2pService, CUSTOM_RELAY_SETTING_KEY, LAN_ONLY_SETTING_KEY,
};
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::settings_repository::SettingsRepository;
use crate::state::{get_database_connection, get_settings_repository, try_get_p2p_service};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;

/// One paired device for the Devices tab.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceDto {
    pub node_id: String,
    pub name: String,
    pub platform: String,
    /// Result of the live reachability probe; `false` when the P2P service
    /// is not running or the dial failed.
    pub online: bool,
    pub paired_at: i64,
    pub last_seen_at: i64,
    pub allow_remote_delegation: bool,
    pub max_execution_mode: String,
    pub workspace_root: Option<String>,
}

impl DeviceDto {
    fn from_peer(peer: &known_peer::Model, online: bool) -> Self {
        Self {
            node_id: peer.node_id.clone(),
            name: peer.name.clone(),
            platform: peer.platform.clone(),
            online,
            paired_at: peer.paired_at,
            last_seen_at: peer.last_seen_at,
            allow_remote_delegation: peer.allow_remote_delegation,
            max_execution_mode: peer.max_execution_mode.clone(),
            workspace_root: peer.workspace_root.clone(),
        }
    }
}

/// A freshly generated pairing ticket: the encoded string to share plus its
/// expiry as Unix milliseconds.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingTicketDto {
    pub ticket: String,
    pub expires_at: i64,
}

/// The device list plus the state of the local P2P service (#3871).
/// `p2pRunning: false` means the service failed to start at app startup:
/// every `online` flag then reports "offline" regardless of the peers, so
/// the UI shows an availability banner instead of misleading statuses.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceListDto {
    pub devices: Vec<DeviceDto>,
    pub p2p_running: bool,
}

fn require_service() -> Result<Arc<P2pService>, String> {
    try_get_p2p_service().cloned().ok_or_else(|| {
        "The P2P service is not running on this device; restart the app to try again.".to_string()
    })
}

fn peers_repo() -> SqliteKnownPeersRepository {
    SqliteKnownPeersRepository::new(get_database_connection().clone())
}

/// Generates a one-time pairing ticket that another device can redeem (#3660).
#[tauri::command]
pub async fn generate_pairing_ticket() -> Result<PairingTicketDto, String> {
    let service = require_service()?;
    let ticket = service.generate_ticket().await.map_err(|e| e.to_string())?;
    let text = ticket.encode().map_err(|e| e.to_string())?;
    Ok(PairingTicketDto {
        ticket: text,
        expires_at: ticket.expires_at,
    })
}

/// Redeems a pairing ticket from another device and stores the new peer (#3660).
#[tauri::command]
pub async fn redeem_pairing_ticket(ticket: String) -> Result<DeviceDto, String> {
    let service = require_service()?;
    let peer = service
        .redeem_ticket(&ticket)
        .await
        .map_err(|e| e.to_string())?;
    Ok(DeviceDto::from_peer(&peer, true))
}

/// Lists paired devices with a live online/offline probe for each (#3660).
/// Probes run in parallel; the per-dial timeout lives inside the service.
/// Without a running P2P service every device reports offline and
/// `p2pRunning` is `false`, so the UI can say the service is unavailable
/// instead of implying every peer is offline (#3871).
#[tauri::command]
pub async fn list_devices() -> Result<DeviceListDto, String> {
    list_devices_with(&peers_repo(), try_get_p2p_service().cloned()).await
}

/// The testable core of [`list_devices`]: the repository and the optional
/// service are injected so the unavailable state needs no global state.
async fn list_devices_with(
    peers_repo: &SqliteKnownPeersRepository,
    service: Option<Arc<P2pService>>,
) -> Result<DeviceListDto, String> {
    let peers = peers_repo.list().await.map_err(|e| e.to_string())?;
    let p2p_running = service.is_some();
    let mut online = vec![false; peers.len()];
    if let Some(service) = service {
        let service = service.clone();
        let mut probes = tokio::task::JoinSet::new();
        for (index, peer) in peers.iter().enumerate() {
            let service = service.clone();
            let node_id = peer.node_id.clone();
            probes
                .spawn(async move { (index, service.reachable(&node_id).await.unwrap_or(false)) });
        }
        while let Some(joined) = probes.join_next().await {
            if let Ok((index, is_online)) = joined {
                online[index] = is_online;
            }
        }
    }
    Ok(DeviceListDto {
        devices: peers
            .iter()
            .zip(online)
            .map(|(peer, is_online)| DeviceDto::from_peer(peer, is_online))
            .collect(),
        p2p_running,
    })
}

/// Canonicalizes an execution mode ceiling, rejecting unknown values instead
/// of silently defaulting them (#3660).
fn canonical_execution_mode(value: &str) -> Result<String, String> {
    value
        .parse::<ExecutionMode>()
        .map(|mode| mode.as_str().to_string())
        .map_err(|_| format!("Unknown execution mode: {value}"))
}

/// Updates one device's remote Session API permissions (#3660): the
/// delegation switch, the execution mode ceiling, and the optional workspace
/// path limit.
#[tauri::command]
pub async fn update_device_permissions(
    node_id: String,
    allow_remote_delegation: bool,
    max_execution_mode: String,
    workspace_root: Option<String>,
) -> Result<(), String> {
    let mode = canonical_execution_mode(&max_execution_mode)?;
    let workspace_root = workspace_root
        .map(|path| path.trim().to_string())
        .filter(|path| !path.is_empty());
    peers_repo()
        .update_permissions(
            &node_id,
            allow_remote_delegation,
            &mode,
            workspace_root.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Forgets a paired device (#3660); a no-op when the node ID is not paired.
#[tauri::command]
pub async fn revoke_device(node_id: String) -> Result<(), String> {
    peers_repo()
        .delete(&node_id)
        .await
        .map_err(|e| e.to_string())
}

/// The current `p2p.customRelayUrl` setting, when set (#3660).
#[tauri::command]
pub async fn get_custom_relay_url() -> Result<Option<String>, String> {
    let stored = get_settings_repository()
        .get(CUSTOM_RELAY_SETTING_KEY)
        .await
        .map_err(|e| e.to_string())?;
    Ok(stored.and_then(|model| P2pService::relay_url_from_stored(&model.value)))
}

/// Sets or clears the `p2p.customRelayUrl` setting (#3660). The URL is
/// validated here so a typo fails fast instead of breaking the P2P start on
/// the next restart. Clearing removes the setting. The running endpoint keeps
/// its current relay mode until the app restarts.
#[tauri::command]
pub async fn set_custom_relay_url(url: Option<String>) -> Result<(), String> {
    let repo = get_settings_repository();
    match url
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        Some(url) => {
            url.parse::<iroh::RelayUrl>()
                .map_err(|_| format!("Not a valid relay URL: {url}"))?;
            repo.set(CUSTOM_RELAY_SETTING_KEY, serde_json::Value::String(url))
                .await
                .map_err(|e| e.to_string())?;
        }
        None => repo
            .delete(CUSTOM_RELAY_SETTING_KEY)
            .await
            .map_err(|e| e.to_string())?,
    }
    Ok(())
}

/// The current `p2p.lanOnly` setting (#3873): `false` when unset.
#[tauri::command]
pub async fn get_lan_only() -> Result<bool, String> {
    P2pService::lan_only_enabled(get_settings_repository())
        .await
        .map_err(|e| e.to_string())
}

/// Sets the `p2p.lanOnly` setting (#3873): when `true`, the endpoint disables
/// the public relays and pairs peers on the local network only. The running
/// endpoint keeps its current relay mode until the app restarts.
#[tauri::command]
pub async fn set_lan_only(lan_only: bool) -> Result<(), String> {
    get_settings_repository()
        .set(LAN_ONLY_SETTING_KEY, serde_json::Value::Bool(lan_only))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Previews what importing the paired device's model and provider settings
/// would change (#3662): entries missing locally plus entries that conflict
/// with a local value. Writes nothing.
#[tauri::command]
pub async fn preview_peer_model_settings(
    node_id: String,
    include_api_keys: bool,
) -> Result<ModelSettingsPreview, String> {
    let service = require_service()?;
    model_settings_import::preview_peer_model_settings(
        &service.remote_client(),
        get_settings_repository(),
        &node_id,
        include_api_keys,
    )
    .await
}

/// Applies the model and provider settings import (#3662): adds every missing
/// entry and resolves each conflict per `choices` (`entry id` ->
/// `overwrite`/`keep`; an unknown value fails the command instead of
/// defaulting). Without keys, the local `apiKey` values survive every write.
#[tauri::command]
pub async fn apply_peer_model_settings(
    node_id: String,
    include_api_keys: bool,
    choices: HashMap<String, String>,
) -> Result<ApplySummary, String> {
    let service = require_service()?;
    let parsed = model_settings_import::parse_conflict_choices(&choices)?;
    model_settings_import::apply_peer_model_settings(
        &service.remote_client(),
        get_settings_repository(),
        &node_id,
        include_api_keys,
        &parsed,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_peer() -> known_peer::Model {
        known_peer::Model {
            node_id: "node-1".to_string(),
            name: "Laptop".to_string(),
            platform: "linux".to_string(),
            last_known_addrs: "[]".to_string(),
            relay_url: None,
            paired_at: 100,
            last_seen_at: 200,
            allow_remote_delegation: true,
            max_execution_mode: "normal".to_string(),
            workspace_root: Some("/work".to_string()),
        }
    }

    #[test]
    fn device_dto_maps_every_peer_field() {
        let dto = DeviceDto::from_peer(&sample_peer(), true);
        assert_eq!(dto.node_id, "node-1");
        assert_eq!(dto.name, "Laptop");
        assert!(dto.online);
        assert!(dto.allow_remote_delegation);
        assert_eq!(dto.max_execution_mode, "normal");
        assert_eq!(dto.workspace_root.as_deref(), Some("/work"));
        assert_eq!(dto.paired_at, 100);
        assert_eq!(dto.last_seen_at, 200);
    }

    #[test]
    fn canonical_execution_mode_accepts_known_values_only() {
        assert_eq!(canonical_execution_mode("normal").unwrap(), "normal");
        assert_eq!(canonical_execution_mode("yolo").unwrap(), "yolo");
        assert_eq!(canonical_execution_mode("unsafe").unwrap(), "unsafe");
        assert!(canonical_execution_mode("turbo").is_err());
    }

    /// #3871: with no P2P service running the list reports
    /// `p2pRunning: false` and every device offline, so the UI can show the
    /// availability banner instead of misleading per-peer statuses.
    #[tokio::test]
    async fn list_devices_without_a_p2p_service_flags_the_unavailable_state() {
        use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
        use sea_orm::{ActiveValue::Set, ConnectionTrait, SqlxSqliteConnector};
        use sea_orm_migration::MigratorTrait;
        use std::str::FromStr;

        let dir = std::env::temp_dir().join(format!(
            "libragent_device_cmds_test_{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.sqlite").to_string_lossy().to_string();
        crate::lifecycle::database::register_sqlite_vec();
        let options =
            SqliteConnectOptions::from_str(&crate::utils::sqlite::format_sqlite_url(&path))
                .expect("sqlite url")
                .create_if_missing(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("migration pool");
        let migrate_db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
        crate::migration::Migrator::up(&migrate_db, None)
            .await
            .expect("migrations");
        migrate_db
            .close()
            .await
            .expect("close migration connection");
        let db = crate::lifecycle::database::connect_sqlite_with_app_pragmas(&path, false)
            .await
            .expect("file db");
        let repo = SqliteKnownPeersRepository::new(db.clone());
        repo.insert(known_peer::ActiveModel {
            node_id: Set("node-1".to_string()),
            name: Set("Laptop".to_string()),
            platform: Set("linux".to_string()),
            last_known_addrs: Set("[]".to_string()),
            relay_url: Set(None),
            paired_at: Set(100),
            last_seen_at: Set(200),
            allow_remote_delegation: Set(true),
            max_execution_mode: Set("normal".to_string()),
            workspace_root: Set(None),
        })
        .await
        .expect("insert peer");

        let list = list_devices_with(&repo, None)
            .await
            .expect("list without service");
        assert!(!list.p2p_running);
        assert_eq!(list.devices.len(), 1);
        assert!(!list.devices[0].online);
        assert_eq!(list.devices[0].node_id, "node-1");

        // The wire shape the frontend reads (#3871).
        let json = serde_json::to_value(&list).expect("serialize");
        assert_eq!(json["p2pRunning"], serde_json::Value::Bool(false));
        assert_eq!(json["devices"][0]["online"], serde_json::Value::Bool(false));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
