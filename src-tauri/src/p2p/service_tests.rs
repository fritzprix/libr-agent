use super::*;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sea_orm::{ConnectionTrait, SqlxSqliteConnector};
use sea_orm_migration::MigratorTrait;
use std::path::Path;
use std::str::FromStr;

async fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("libragent_p2p_test_{tag}_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

/// A test device: its own migrated SQLite file, a fresh key, and
/// (optionally) the background tasks running.
async fn new_test_device(
    dir: &Path,
    tag: &str,
    with_background: bool,
) -> (P2pService, SecretKey, DatabaseConnection) {
    let key = SecretKey::generate();
    let path = dir
        .join(format!("db_{tag}.sqlite"))
        .to_string_lossy()
        .to_string();
    // Migrations run on a single connection, as in startup: table-rebuild
    // migrations hop across pooled connections otherwise.
    crate::lifecycle::database::register_sqlite_vec();
    let options = SqliteConnectOptions::from_str(&crate::utils::sqlite::format_sqlite_url(&path))
        .expect("sqlite url")
        .create_if_missing(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("migration pool");
    let migrate_db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
    migration::Migrator::up(&migrate_db, None)
        .await
        .expect("migrations");
    migrate_db
        .close()
        .await
        .expect("close migration connection");
    let db = crate::lifecycle::database::connect_sqlite_with_app_pragmas(&path, false)
        .await
        .expect("file db");
    // Test seam (#3873): bind with relays disabled so test devices never
    // reach the n0 production relays.
    let svc =
        P2pService::bind_with_relay_mode(key.clone(), db.clone(), None, RelayMode::Disabled)
            .await
            .unwrap();
    if with_background {
        svc.spawn_background();
    }
    (svc, key, db)
}

/// One-shot pairing of two devices through a ticket (#3658 test scenario).
async fn pair(a: &P2pService, b: &P2pService) {
    let ticket = a.generate_ticket().await.unwrap();
    b.redeem_ticket(&ticket.encode().unwrap()).await.unwrap();
}

#[tokio::test]
async fn ticket_pairs_two_devices_and_stores_both_with_addrs() {
    let dir = temp_dir("pair").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (b, _, _) = new_test_device(&dir, "b", true).await;

    pair(&a, &b).await;

    // The redeemer stored the issuer with its addresses ...
    let stored_a = b.peers.get(a.node_id()).await.unwrap().unwrap();
    let addrs: Vec<String> = serde_json::from_str(&stored_a.last_known_addrs).unwrap();
    assert!(
        !addrs.is_empty(),
        "peer must be stored with last_known_addrs"
    );
    assert_eq!(stored_a.name, device_name());
    // ... and the issuer stored the redeemer.
    assert!(a.peers.get(b.node_id()).await.unwrap().is_some());

    cleanup(&dir);
}

#[tokio::test]
async fn paired_devices_reconnect_after_restart_without_pairing() {
    let dir = temp_dir("reconnect").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (b, b_key, b_db) = new_test_device(&dir, "b", true).await;
    pair(&a, &b).await;

    // "Restart" device b: same key, same database, fresh service.
    let b2 = P2pService::bind_with_relay_mode(b_key, b_db, None, RelayMode::Disabled)
        .await
        .unwrap();
    // One-shot reconnect (the background sweep would take up to 60s).
    let peers = b2.peers.list().await.unwrap();
    let a_peer = peers
        .iter()
        .find(|p| p.node_id == *a.node_id())
        .unwrap()
        .clone();
    dial_and_exchange(&b2.endpoint, &b2.peers, &a_peer, b2.node_id())
        .await
        .unwrap();

    // a accepted the reconnect from the already-known node ID.
    assert!(a.peers.get(b2.node_id()).await.unwrap().is_some());

    cleanup(&dir);
}

#[tokio::test]
async fn reused_ticket_is_rejected() {
    let dir = temp_dir("reuse").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (c, _, _) = new_test_device(&dir, "c", true).await;
    let (d, _, _) = new_test_device(&dir, "d", true).await;

    let ticket = a.generate_ticket().await.unwrap();
    let text = ticket.encode().unwrap();
    // First redemption pairs c ...
    c.redeem_ticket(&text).await.unwrap();
    // ... the same ticket must not pair d.
    assert!(d.redeem_ticket(&text).await.is_err());
    assert!(a.peers.get(d.node_id()).await.unwrap().is_none());

    cleanup(&dir);
}

#[tokio::test]
async fn expired_ticket_is_rejected_before_dialing() {
    let dir = temp_dir("expired").await;
    let (a, _, _) = new_test_device(&dir, "a", false).await;
    let (c, _, _) = new_test_device(&dir, "c", false).await;

    let mut ticket = a.generate_ticket().await.unwrap();
    ticket.expires_at = now_ms() - 1;
    let text = ticket.encode().unwrap();

    assert!(c.redeem_ticket(&text).await.is_err());
    assert!(a.peers.get(c.node_id()).await.unwrap().is_none());

    cleanup(&dir);
}

#[tokio::test]
async fn connection_from_unpaired_node_is_closed_and_not_stored() {
    let dir = temp_dir("gate").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (c, _, _) = new_test_device(&dir, "c", true).await;

    // c dials a directly, as an unpaired peer without a ticket would.
    let a_addr = a.endpoint.addr();
    let conn = timeout(Duration::from_secs(5), c.endpoint.connect(a_addr, ALPN))
        .await
        .unwrap()
        .unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let hello = serde_json::to_vec(&build_hello(&c.endpoint, c.node_id(), None)).unwrap();
    send.write_all(&hello).await.unwrap();
    send.finish().unwrap();

    // a must not answer with a valid pairing hello.
    let outcome = timeout(Duration::from_secs(5), recv.read_to_end(MAX_HELLO_BYTES)).await;
    let got_valid_reply = match outcome {
        Ok(Ok(bytes)) => serde_json::from_slice::<Hello>(&bytes).is_ok(),
        _ => false,
    };
    assert!(
        !got_valid_reply,
        "unpaired peer must not receive a pairing reply"
    );
    assert!(a.peers.get(c.node_id()).await.unwrap().is_none());

    cleanup(&dir);
}

/// #3868: a failed incoming QUIC handshake (here: a dial with an ALPN the
/// issuer does not serve) must not tear down the accept loop; a later
/// pairing through the same endpoint must still succeed.
#[tokio::test]
async fn failed_incoming_handshake_keeps_accept_loop_alive() {
    let dir = temp_dir("handshake_fail").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (b, _, _) = new_test_device(&dir, "b", true).await;

    // b dials a with an ALPN a does not serve: the QUIC handshake fails
    // on both sides. Before #3868 the failed incoming handshake tore
    // down a's accept loop, and every later pairing attempt timed out.
    let a_addr = a.endpoint.addr();
    let mismatched = timeout(
        Duration::from_secs(5),
        b.endpoint.connect(a_addr, b"invalid/alpn"),
    )
    .await;
    assert!(
        matches!(mismatched, Ok(Err(_)) | Err(_)),
        "mismatched-ALPN dial must fail"
    );

    // Let a's accept loop process the failed handshake, then a real
    // pairing must still succeed: the loop survived.
    tokio::time::sleep(Duration::from_millis(500)).await;
    pair(&a, &b).await;

    assert!(a.peers.get(b.node_id()).await.unwrap().is_some());
    assert!(b.peers.get(a.node_id()).await.unwrap().is_some());

    cleanup(&dir);
}

#[tokio::test]
async fn deleted_peer_cannot_connect_again() {
    let dir = temp_dir("deleted").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (b, _, _) = new_test_device(&dir, "b", true).await;
    pair(&a, &b).await;

    // a forgets b ...
    a.peers.delete(b.node_id()).await.unwrap();
    // ... so b's reconnect attempt must fail and not re-pair.
    let peers = b.peers.list().await.unwrap();
    let a_peer = peers
        .iter()
        .find(|p| p.node_id == *a.node_id())
        .unwrap()
        .clone();
    assert!(
        dial_and_exchange(&b.endpoint, &b.peers, &a_peer, b.node_id())
            .await
            .is_err()
    );
    assert!(a.peers.get(b.node_id()).await.unwrap().is_none());

    cleanup(&dir);
}

/// #3872: the merge puts the observed socket addresses first (they must
/// survive the cap), appends the unseen self-reported addrs, drops
/// duplicates, and bounds the total at `MAX_STORED_ADDRS`.
#[test]
fn merge_addrs_puts_observed_first_dedups_and_bounds() {
    let hello = vec!["10.0.0.1:7000".to_string(), "10.0.0.2:7000".to_string()];
    let observed = vec![
        // Already self-reported: must appear exactly once, in first place.
        "10.0.0.2:7000".parse::<SocketAddr>().unwrap(),
        "192.168.1.5:51234".parse::<SocketAddr>().unwrap(),
    ];
    assert_eq!(
        merge_addrs(&hello, &observed),
        vec!["10.0.0.2:7000", "192.168.1.5:51234", "10.0.0.1:7000"]
    );

    // The exact #3872 failure mode: a churny peer advertising at least
    // `MAX_STORED_ADDRS` self-reported addrs must not truncate away the
    // proven working observed socket address.
    let many: Vec<String> = (0..30).map(|i| format!("10.0.0.{i}:7000")).collect();
    let extra = vec!["172.16.0.9:1234".parse::<SocketAddr>().unwrap()];
    let merged = merge_addrs(&many, &extra);
    assert_eq!(merged.len(), MAX_STORED_ADDRS);
    assert_eq!(
        merged[0], "172.16.0.9:1234",
        "observed must survive the cap"
    );
    assert_eq!(&merged[1..], &many[..MAX_STORED_ADDRS - 1]);
}

/// #3872 (gatekeeper G1.3): a paired peer reconnecting through the
/// paired path (`handle_paired_conn`) with an empty `Hello.addrs`
/// refreshes its stored record with the observed connecting socket
/// address, and the issuer can then dial it back via `reachable()`.
#[tokio::test]
async fn paired_reconnect_with_empty_hello_addrs_is_reachable_via_observed_addr() {
    let dir = temp_dir("observed_paired").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (b, _, _) = new_test_device(&dir, "b", true).await;
    pair(&a, &b).await;

    // Lose b's self-reported addrs in a's record, so only an observed
    // address can make b dialable again.
    a.peers
        .update_contact(b.node_id(), now_ms(), "[]", None)
        .await
        .unwrap();

    // b reconnects through the paired path (known peer, no ticket) with
    // a Hello that deliberately omits its self-reported addresses.
    let conn = timeout(
        Duration::from_secs(5),
        b.endpoint.connect(a.endpoint.addr(), ALPN),
    )
    .await
    .unwrap()
    .unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let hello = Hello {
        node_id: b.node_id().to_string(),
        name: device_name(),
        platform: std::env::consts::OS.to_string(),
        addrs: vec![],
        relay_url: None,
        secret: None,
    };
    send.write_all(&serde_json::to_vec(&hello).unwrap())
        .await
        .unwrap();
    send.finish().unwrap();
    let reply: Hello = serde_json::from_slice(
        &timeout(Duration::from_secs(5), recv.read_to_end(MAX_HELLO_BYTES))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply.node_id, a.node_id());

    // handle_paired_conn persisted the observed connecting socket.
    let stored = a.peers.get(b.node_id()).await.unwrap().unwrap();
    let addrs: Vec<String> = serde_json::from_str(&stored.last_known_addrs).unwrap();
    assert!(
        !addrs.is_empty(),
        "the observed connecting address must be persisted"
    );
    let b_ips: Vec<std::net::IpAddr> = b.endpoint.addr().ip_addrs().map(|addr| addr.ip()).collect();
    assert!(
        addrs.iter().any(|text| b_ips.contains(
            &text
                .parse::<SocketAddr>()
                .expect("stored address must parse")
                .ip()
        )),
        "stored {addrs:?} must come from b's own socket ({b_ips:?})"
    );

    // Outbound reachability through the persisted observed address.
    assert!(
        a.reachable(b.node_id()).await.unwrap(),
        "a must reach b via the observed address persisted by handle_paired_conn"
    );

    cleanup(&dir);
}

/// #3872: an inbound peer whose Hello omits every self-reported address
/// (the multi-homed-host failure mode) still gets the observed connecting
/// socket address persisted, and the stored record feeds
/// `endpoint_addr_from_peer` a dialable address list.
#[tokio::test]
async fn inbound_peer_omitting_hello_addrs_still_stores_observed_addr() {
    let dir = temp_dir("observed_addr").await;
    let (a, _, _) = new_test_device(&dir, "a", true).await;
    let (c, _, _) = new_test_device(&dir, "c", true).await;

    // a issues a ticket; c redeems it manually with a Hello that
    // deliberately omits its self-reported addresses.
    let ticket = a.generate_ticket().await.unwrap();
    let a_addr = a.endpoint.addr();
    let conn = timeout(Duration::from_secs(5), c.endpoint.connect(a_addr, ALPN))
        .await
        .unwrap()
        .unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    let hello = Hello {
        node_id: c.node_id().to_string(),
        name: device_name(),
        platform: std::env::consts::OS.to_string(),
        addrs: vec![],
        relay_url: None,
        secret: Some(ticket.secret.clone()),
    };
    send.write_all(&serde_json::to_vec(&hello).unwrap())
        .await
        .unwrap();
    send.finish().unwrap();
    // a's pairing confirmation completes the issuer-side exchange.
    let reply: Hello = serde_json::from_slice(
        &timeout(Duration::from_secs(5), recv.read_to_end(MAX_HELLO_BYTES))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply.node_id, a.node_id());

    // The stored record carries the observed socket address even though
    // the Hello reported none.
    let stored = a.peers.get(c.node_id()).await.unwrap().unwrap();
    let addrs: Vec<String> = serde_json::from_str(&stored.last_known_addrs).unwrap();
    assert!(
        !addrs.is_empty(),
        "the observed connecting address must be persisted"
    );
    let parsed: Vec<SocketAddr> = addrs
        .iter()
        .map(|text| text.parse().expect("stored address must parse"))
        .collect();
    let c_ips: Vec<std::net::IpAddr> = c.endpoint.addr().ip_addrs().map(|addr| addr.ip()).collect();
    assert!(
        parsed.iter().any(|addr| c_ips.contains(&addr.ip())),
        "observed address {parsed:?} must come from c's own socket ({c_ips:?})"
    );

    // The stored record feeds endpoint_addr_from_peer the same addresses
    // (#3872 acceptance criterion).
    let dial = endpoint_addr_from_peer(&stored).unwrap();
    let dial_ips: Vec<String> = dial.ip_addrs().map(|addr| addr.to_string()).collect();
    for addr in &parsed {
        assert!(
            dial_ips.contains(&addr.to_string()),
            "endpoint_addr_from_peer must expose {addr} (got {dial_ips:?})"
        );
    }

    cleanup(&dir);
}

#[test]
fn relay_url_unwraps_the_json_encoded_setting_text() {
    // A URL written through the settings repository arrives JSON-quoted
    // (`Value::to_string()`); relay_mode must still parse it (#3660).
    assert_eq!(
        P2pService::relay_url_from_stored("\"https://relay.example:443\"").as_deref(),
        Some("https://relay.example:443")
    );
    // A raw, never JSON-encoded value still parses.
    assert_eq!(
        P2pService::relay_url_from_stored("https://relay.example:443").as_deref(),
        Some("https://relay.example:443")
    );
    assert_eq!(P2pService::relay_url_from_stored("  ").as_deref(), None);
    assert_eq!(P2pService::relay_url_from_stored("").as_deref(), None);
    // A stored JSON null must not stringify to "null" and reach
    // RelayUrl::parse (#3660 review S1.1).
    assert_eq!(P2pService::relay_url_from_stored("null").as_deref(), None);
}

// #3873: the relay policy resolved from settings. Every case runs against
// a real migrated database so the settings path (JSON-encoded values) is
// exercised exactly as in production.

async fn settings_repo_for_test(
    dir: &Path,
    tag: &str,
) -> (DatabaseConnection, SqliteSettingsRepository) {
    let db = crate::p2p::remote_session::testing::migrated_db(dir, tag).await;
    let repo = SqliteSettingsRepository::new(db.clone());
    (db, repo)
}

#[tokio::test]
async fn relay_mode_defaults_to_builtin_relays_when_unset() {
    let dir = temp_dir("relay_default").await;
    let (_db, repo) = settings_repo_for_test(&dir, "relay_default").await;
    assert_eq!(
        P2pService::relay_mode(&repo).await.unwrap(),
        RelayMode::Default,
        "unset settings must select iroh's built-in production relays"
    );
    cleanup(&dir);
}

#[tokio::test]
async fn relay_mode_uses_the_custom_url_when_set() {
    let dir = temp_dir("relay_custom").await;
    let (_db, repo) = settings_repo_for_test(&dir, "relay_custom").await;
    repo.set(
        CUSTOM_RELAY_SETTING_KEY,
        serde_json::Value::String("https://relay.example:443".to_string()),
    )
    .await
    .unwrap();
    let mode = P2pService::relay_mode(&repo).await.unwrap();
    assert!(
        matches!(mode, RelayMode::Custom(_)),
        "a custom relay URL must win over the built-in relays: {mode:?}"
    );
    cleanup(&dir);
}

#[tokio::test]
async fn relay_mode_lan_only_disables_relays() {
    let dir = temp_dir("relay_lan").await;
    let (_db, repo) = settings_repo_for_test(&dir, "relay_lan").await;
    repo.set(LAN_ONLY_SETTING_KEY, serde_json::Value::Bool(true))
        .await
        .unwrap();
    assert_eq!(
        P2pService::relay_mode(&repo).await.unwrap(),
        RelayMode::Disabled,
        "p2p.lanOnly must disable the public relays"
    );
    // An unset or non-bool `p2p.lanOnly` never locks relays off.
    repo.set(
        LAN_ONLY_SETTING_KEY,
        serde_json::Value::String("yes".into()),
    )
    .await
    .unwrap();
    assert_eq!(
        P2pService::relay_mode(&repo).await.unwrap(),
        RelayMode::Default
    );
    cleanup(&dir);
}

#[tokio::test]
async fn relay_mode_custom_url_wins_over_lan_only() {
    let dir = temp_dir("relay_both").await;
    let (_db, repo) = settings_repo_for_test(&dir, "relay_both").await;
    repo.set(
        CUSTOM_RELAY_SETTING_KEY,
        serde_json::Value::String("https://relay.example:443".to_string()),
    )
    .await
    .unwrap();
    repo.set(LAN_ONLY_SETTING_KEY, serde_json::Value::Bool(true))
        .await
        .unwrap();
    let mode = P2pService::relay_mode(&repo).await.unwrap();
    assert!(
        matches!(mode, RelayMode::Custom(_)),
        "an explicit custom relay URL must win over LAN-only: {mode:?}"
    );
    cleanup(&dir);
}

#[tokio::test]
async fn relay_mode_invalid_custom_url_is_an_error() {
    let dir = temp_dir("relay_invalid").await;
    let (_db, repo) = settings_repo_for_test(&dir, "relay_invalid").await;
    repo.set(
        CUSTOM_RELAY_SETTING_KEY,
        serde_json::Value::String("not a url".to_string()),
    )
    .await
    .unwrap();
    assert!(
        P2pService::relay_mode(&repo).await.is_err(),
        "an invalid custom relay URL must fail fast, not silently fall back"
    );
    cleanup(&dir);
}

#[tokio::test]
async fn lan_only_enabled_reads_the_stored_bool() {
    let dir = temp_dir("lan_flag").await;
    let (_db, repo) = settings_repo_for_test(&dir, "lan_flag").await;
    assert!(!P2pService::lan_only_enabled(&repo).await.unwrap());
    repo.set(LAN_ONLY_SETTING_KEY, serde_json::Value::Bool(true))
        .await
        .unwrap();
    assert!(P2pService::lan_only_enabled(&repo).await.unwrap());
    cleanup(&dir);
}
