//! P2P service: endpoint lifecycle, one-time pairing, connection gating, and
//! reconnect (#3658).
//!
//! Connections are transient: every connection (pairing or reconnect) carries
//! a `Hello` message that refreshes the peer's `known_peers` contact info,
//! then the connection closes. Reachability is answered by dialing the stored
//! record.

use std::collections::HashMap;
use std::future::IntoFuture;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use iroh::endpoint::presets;
use iroh::endpoint::{Connection, Incoming, RelayMode};
use iroh::{Endpoint, EndpointAddr, PublicKey, RelayUrl, SecretKey, TransportAddr};
use sea_orm::{ActiveValue, DatabaseConnection};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::entity::known_peer;
use crate::p2p::remote_session::client::{IrohTransport, RemoteSessionClient};
use crate::p2p::remote_session::handler::{serve_connection, RemoteSessionContext};
use crate::p2p::remote_session::REMOTE_ALPN;
use crate::p2p::ticket::PairingTicket;
use crate::p2p::{ALPN, CUSTOM_RELAY_SETTING_KEY, LAN_ONLY_SETTING_KEY};
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::{SettingsRepository, SqliteSettingsRepository};

/// Pairing tickets are valid for five minutes.
const TICKET_TTL_MS: i64 = 5 * 60 * 1000;
/// How often the reconnect sweep dials every known peer.
const RECONNECT_INTERVAL: Duration = Duration::from_secs(60);
/// Timeout for a dial attempt (reconnect and reachability).
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for reading a peer's Hello on an established connection.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a sender waits for the reader to close the connection after the
/// reply was sent (see `pair_as_issuer`).
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Upper bound for a Hello message on the wire.
const MAX_HELLO_BYTES: usize = 64 * 1024;
/// Maximum number of direct addresses stored per peer (#3872): the
/// self-reported Hello addrs come first and observed inbound socket
/// addresses are appended up to this bound, so a multi-homed or churny
/// peer cannot grow its record without limit.
const MAX_STORED_ADDRS: usize = 16;

/// Upper bound for the home-relay wait in [`P2pService::generate_ticket`]
/// (#3873): long enough for a healthy relay connection, short enough that an
/// offline machine still gets a ticket.
const RELAY_ONLINE_WAIT: Duration = Duration::from_secs(3);

/// A pending one-time pairing secret held by the issuing device.
#[derive(Clone, Debug)]
struct PendingTicket {
    expires_at: i64,
    used: bool,
}

/// Message exchanged on every P2P connection, pairing or reconnect (#3658).
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Hello {
    node_id: String,
    name: String,
    platform: String,
    addrs: Vec<String>,
    relay_url: Option<String>,
    /// Present only on pairing connections.
    secret: Option<String>,
}

/// The running P2P service for one device (#3658).
pub struct P2pService {
    endpoint: Endpoint,
    peers: SqliteKnownPeersRepository,
    pending: Arc<Mutex<HashMap<String, PendingTicket>>>,
    my_node_id: String,
    /// The remote Session API context (#3659); `None` keeps the remote API
    /// closed (default-deny).
    remote: Option<Arc<RemoteSessionContext>>,
    /// Whether the endpoint has any relay configured (#3873): gates the
    /// bounded home-relay wait in [`P2pService::generate_ticket`].
    relays_enabled: bool,
}

impl P2pService {
    /// Starts the P2P endpoint for the GUI app: persistent device key, relay
    /// policy from settings (#3873 — built-in production relays by default, a
    /// custom relay from `p2p.customRelayUrl`, or LAN-only from
    /// `p2p.lanOnly`), and the accept/reconnect background tasks (#3658).
    ///
    /// Requires the global database connection (set during app setup). A
    /// failure here must not stop the app; callers log and continue.
    pub async fn start() -> Result<Self> {
        let key = crate::p2p::device_key::load_or_create_device_key()?;
        let db = crate::state::get_database_connection().clone();
        // Remote Session API (#3659): production permissions, ownership, and
        // operations. Without a live agent session manager the API stays
        // closed (default-deny).
        let remote = RemoteSessionContext::production(db.clone());
        if remote.is_none() {
            log::warn!("p2p remote Session API disabled: no agent session manager initialized");
        }
        let service = Self::bind_with_remote(key, db, remote).await?;
        service.spawn_background();
        Ok(service)
    }

    /// Binds the endpoint with an explicit key and database (testable seam).
    pub async fn bind(key: SecretKey, db: DatabaseConnection) -> Result<Self> {
        Self::bind_with_remote(key, db, None).await
    }

    /// Binds the endpoint with an explicit key, database, and optional remote
    /// Session API context (#3659). Both application protocols are advertised:
    /// the #3658 pairing/reconnect ALPN and the remote Session API ALPN. With
    /// `remote` set to `None`, remote API connections are refused
    /// (default-deny).
    pub async fn bind_with_remote(
        key: SecretKey,
        db: DatabaseConnection,
        remote: Option<Arc<RemoteSessionContext>>,
    ) -> Result<Self> {
        let relay_mode = Self::relay_mode(&SqliteSettingsRepository::new(db.clone())).await?;
        Self::bind_with_relay_mode(key, db, remote, relay_mode).await
    }

    /// Binds the endpoint with an explicit relay mode. The test seam (#3873):
    /// test devices bind with `RelayMode::Disabled` so they never reach the
    /// n0 production relays, keeping the suite offline and deterministic.
    pub(crate) async fn bind_with_relay_mode(
        key: SecretKey,
        db: DatabaseConnection,
        remote: Option<Arc<RemoteSessionContext>>,
        relay_mode: RelayMode,
    ) -> Result<Self> {
        let peers = SqliteKnownPeersRepository::new(db.clone());
        // `presets::Minimal` sets only the mandatory crypto provider. The
        // `N0` preset would additionally publish to and resolve from
        // n0.computer's DNS address-lookup servers (iroh 1.7.0
        // `endpoint/presets.rs`); the relay policy of #3658/#3873 keeps those
        // out, so relays come solely from the explicit `relay_mode` relay map.
        let relays_enabled = !matches!(relay_mode, RelayMode::Disabled);
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(key)
            .relay_mode(relay_mode)
            .alpns(vec![ALPN.to_vec(), REMOTE_ALPN.to_vec()])
            .bind()
            .await
            .context("iroh endpoint bind failed")?;
        let my_node_id = endpoint.id().to_string();
        Ok(Self {
            endpoint,
            peers,
            pending: Arc::new(Mutex::new(HashMap::new())),
            my_node_id,
            remote,
            relays_enabled,
        })
    }

    /// This device's node ID (the Ed25519 public key in string form).
    pub fn node_id(&self) -> &str {
        &self.my_node_id
    }

    /// The remote Session API client for this device (#3659): runs the five
    /// operations against a known peer over the remote ALPN, retrying dropped
    /// connections under the same request IDs.
    pub fn remote_client(&self) -> RemoteSessionClient {
        RemoteSessionClient::new(self.iroh_transport())
    }

    /// The raw remote call transport (#3659); wiring and test seam.
    pub(crate) fn iroh_transport(&self) -> Arc<IrohTransport> {
        Arc::new(IrohTransport::new(
            self.endpoint.clone(),
            self.peers.clone(),
        ))
    }

    /// The relay policy from settings (#3873): a valid `p2p.customRelayUrl`
    /// wins (`RelayMode::custom` with that single relay); otherwise
    /// `p2p.lanOnly` disables relays entirely; otherwise the endpoint uses
    /// iroh's built-in production relays (`RelayMode::Default`, the n0 relay
    /// map — no DNS address-lookup servers).
    async fn relay_mode(settings: &SqliteSettingsRepository) -> Result<RelayMode> {
        if let Some(model) = settings.get(CUSTOM_RELAY_SETTING_KEY).await? {
            if let Some(url) = Self::relay_url_from_stored(&model.value) {
                let relay: RelayUrl = url.parse().with_context(|| {
                    format!("p2p.customRelayUrl is not a valid relay URL: {url}")
                })?;
                return Ok(RelayMode::custom([relay]));
            }
        }
        if Self::lan_only_enabled(settings).await? {
            return Ok(RelayMode::Disabled);
        }
        Ok(RelayMode::Default)
    }

    /// The `p2p.lanOnly` setting (#3873): `false` when unset or not a JSON
    /// bool, so a corrupt value can never lock relays off unexpectedly.
    pub(crate) async fn lan_only_enabled(settings: &SqliteSettingsRepository) -> Result<bool> {
        let stored = settings.get(LAN_ONLY_SETTING_KEY).await?;
        let Some(model) = stored else {
            return Ok(false);
        };
        let parsed = serde_json::from_str::<serde_json::Value>(&model.value)
            .unwrap_or(serde_json::Value::Null);
        Ok(parsed.as_bool().unwrap_or(false))
    }

    /// Extracts the relay URL from the stored `p2p.customRelayUrl` setting
    /// text. The settings table stores JSON-encoded values
    /// (`repositories/settings_repository.rs` serializes `Value::to_string()`),
    /// so a URL written through the app arrives quoted; unwrap it before
    /// trimming. `None` when unset or empty (#3660).
    pub(crate) fn relay_url_from_stored(stored: &str) -> Option<String> {
        let value = serde_json::from_str::<serde_json::Value>(stored)
            .ok()
            .map(|parsed| match parsed {
                serde_json::Value::String(text) => text,
                // A JSON null must not stringify to "null" and reach
                // RelayUrl::parse; treat it as unset (#3660 review S1.1).
                serde_json::Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| stored.to_string());
        let url = value.trim();
        if url.is_empty() {
            None
        } else {
            Some(url.to_string())
        }
    }

    /// Generates a one-time pairing ticket carrying this device's node ID,
    /// direct addresses, and the relay URL when the endpoint has one (#3873).
    pub async fn generate_ticket(&self) -> Result<PairingTicket> {
        // iroh's `bind` returns before a home relay is picked (iroh 1.7.0
        // `endpoint.rs`: the endpoint "can be dialed, but almost certainly
        // hasn't finished picking a relay"). When relays are enabled, wait —
        // bounded, so an offline machine still gets a ticket — for the relay
        // selection instead of shipping a ticket without the relay URL.
        if self.relays_enabled && self.endpoint.addr().relay_urls().next().is_none() {
            let _ = timeout(RELAY_ONLINE_WAIT, self.endpoint.online()).await;
        }
        let addr = self.endpoint.addr();
        let expires_at = now_ms() + TICKET_TTL_MS;
        let ticket = PairingTicket {
            node_id: self.my_node_id.clone(),
            addrs: addr.ip_addrs().map(|a| a.to_string()).collect(),
            relay_url: addr.relay_urls().next().map(|r| r.to_string()),
            secret: uuid::Uuid::new_v4().simple().to_string(),
            expires_at,
        };
        {
            let mut pending_map = self.pending.lock().await;
            // Keep the map bounded: drop expired and spent secrets. A reused
            // ticket is then rejected as "unknown" — same outcome.
            pending_map.retain(|_, entry| entry.expires_at > now_ms());
            pending_map.insert(
                ticket.secret.clone(),
                PendingTicket {
                    expires_at,
                    used: false,
                },
            );
        }
        Ok(ticket)
    }

    /// Redeems a pairing ticket: dials the ticket's node, presents the one-time
    /// secret, and stores the peer once the issuer confirms (#3658).
    pub async fn redeem_ticket(&self, ticket_text: &str) -> Result<known_peer::Model> {
        let ticket = PairingTicket::decode(ticket_text)?;
        if ticket.is_expired(now_ms()) {
            return Err(anyhow!("pairing ticket expired"));
        }
        let node_id: PublicKey = ticket
            .node_id
            .parse()
            .context("ticket node_id is not a valid public key")?;
        let addr = endpoint_addr_from_parts(&node_id, &ticket.addrs, ticket.relay_url.as_deref())?;
        let conn = timeout(DIAL_TIMEOUT, self.endpoint.connect(addr, ALPN))
            .await
            .context("pairing dial timed out")?
            .context("pairing dial failed")?;
        pair_as_redeemer(
            conn,
            &self.peers,
            &self.endpoint,
            &self.my_node_id,
            &ticket.secret,
        )
        .await
    }

    /// Reports whether a known peer is reachable now (#3658): dials the stored
    /// record with a timeout; a successful dial-and-hello counts as reachable.
    pub async fn reachable(&self, node_id: &str) -> Result<bool> {
        let peer = match self.peers.get(node_id).await? {
            Some(peer) => peer,
            None => return Ok(false),
        };
        Ok(
            dial_and_exchange(&self.endpoint, &self.peers, &peer, &self.my_node_id)
                .await
                .is_ok(),
        )
    }

    /// Spawns the accept loop and the reconnect sweep. Both tasks hold endpoint
    /// and repository clones, so the service handle can be dropped safely.
    pub fn spawn_background(&self) {
        let endpoint = self.endpoint.clone();
        let peers = self.peers.clone();
        let pending = self.pending.clone();
        let my_node_id = self.my_node_id.clone();
        let remote = self.remote.clone();
        tokio::spawn(accept_loop(endpoint, peers, pending, my_node_id, remote));
        let endpoint = self.endpoint.clone();
        let peers = self.peers.clone();
        let my_node_id = self.my_node_id.clone();
        tokio::spawn(async move {
            reconnect_loop(endpoint, peers, my_node_id).await;
        });
    }
}

/// Builds the Hello message sent on every connection (#3658).
fn build_hello(endpoint: &Endpoint, my_node_id: &str, secret: Option<&str>) -> Hello {
    let addr = endpoint.addr();
    let addrs: Vec<String> = addr.ip_addrs().map(|a| a.to_string()).collect();
    let relay_url = addr.relay_urls().next().map(|r| r.to_string());
    Hello {
        node_id: my_node_id.to_string(),
        name: device_name(),
        platform: std::env::consts::OS.to_string(),
        addrs,
        relay_url,
        secret: secret.map(|s| s.to_string()),
    }
}

/// Best-effort human device name for pairing.
fn device_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "device".to_string())
}

/// Current Unix time in milliseconds.
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Builds an `EndpointAddr` from a node ID, direct addresses, and an optional
/// relay URL (the reconnect path from a stored record, #3658).
fn endpoint_addr_from_parts(
    node_id: &PublicKey,
    addrs: &[String],
    relay_url: Option<&str>,
) -> Result<EndpointAddr> {
    let mut addr = EndpointAddr::new(*node_id);
    for text in addrs {
        match text.parse() {
            Ok(socket) => {
                addr = addr.with_ip_addr(socket);
            }
            Err(e) => log::debug!("p2p ignoring invalid stored address {text}: {e}"),
        }
    }
    if let Some(relay) = relay_url {
        match relay.parse::<RelayUrl>() {
            Ok(relay_url) => {
                addr = addr.with_relay_url(relay_url);
            }
            Err(e) => log::debug!("p2p ignoring invalid stored relay URL {relay}: {e}"),
        }
    }
    Ok(addr)
}

/// Builds the dial address of a stored peer record (#3658). Shared with the
/// remote Session API client (#3659), which dials the same stored records.
pub(crate) fn endpoint_addr_from_peer(peer: &known_peer::Model) -> Result<EndpointAddr> {
    let node_id: PublicKey = peer
        .node_id
        .parse()
        .context("stored node_id is not a valid public key")?;
    let addrs: Vec<String> = serde_json::from_str(&peer.last_known_addrs).unwrap_or_default();
    endpoint_addr_from_parts(&node_id, &addrs, peer.relay_url.as_deref())
}

/// The direct socket addresses observed on an inbound connection (#3872):
/// the peer's address on its established QUIC paths. On multi-homed hosts
/// (VPN, Docker bridges, several NICs) a peer's self-reported Hello addrs
/// can omit or deprioritize the very socket it connected from; the observed
/// address is one we know reaches the peer right now. Relay and custom
/// paths carry no peer socket address and are skipped. The selected path
/// comes first.
fn observed_direct_addrs(conn: &Connection) -> Vec<SocketAddr> {
    let paths = conn.paths();
    let mut selected = Vec::new();
    let mut others = Vec::new();
    for path in paths.iter() {
        if let TransportAddr::Ip(addr) = path.remote_addr() {
            if path.is_selected() {
                selected.push(*addr);
            } else {
                others.push(*addr);
            }
        }
    }
    selected.extend(others);
    selected
}

/// Merges the self-reported Hello addrs with the observed inbound socket
/// addresses (#3872): the observed addresses go first — they are sockets we
/// know reach the peer right now, and on a multi-homed host advertising
/// `MAX_STORED_ADDRS` self-reported addrs they must not be truncated away —
/// followed by the unseen Hello entries. Duplicates are dropped and the
/// combined list is bounded by `MAX_STORED_ADDRS`.
fn merge_addrs(hello_addrs: &[String], observed: &[SocketAddr]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    let candidates = observed
        .iter()
        .map(ToString::to_string)
        .chain(hello_addrs.iter().cloned());
    for addr in candidates {
        if merged.len() >= MAX_STORED_ADDRS {
            break;
        }
        if !merged.contains(&addr) {
            merged.push(addr);
        }
    }
    merged
}

/// Stores (or refreshes) a peer from a Hello message (#3658). `observed`
/// carries the direct socket addresses seen on the inbound connection
/// (#3872) and is empty for the outbound-dial pairing path.
async fn store_peer(
    peers: &SqliteKnownPeersRepository,
    hello: &Hello,
    observed: &[SocketAddr],
) -> Result<known_peer::Model> {
    let now = now_ms();
    let addrs_json = serde_json::to_string(&merge_addrs(&hello.addrs, observed))
        .context("addrs serialize failed")?;
    if peers.get(&hello.node_id).await?.is_some() {
        peers
            .update_contact(&hello.node_id, now, &addrs_json, hello.relay_url.as_deref())
            .await?;
    } else {
        let peer = known_peer::ActiveModel {
            node_id: ActiveValue::Set(hello.node_id.clone()),
            name: ActiveValue::Set(hello.name.clone()),
            platform: ActiveValue::Set(hello.platform.clone()),
            last_known_addrs: ActiveValue::Set(addrs_json.clone()),
            relay_url: ActiveValue::Set(hello.relay_url.clone()),
            paired_at: ActiveValue::Set(now),
            last_seen_at: ActiveValue::Set(now),
            // New peers get the remote Session API defaults (#3659): the
            // column defaults keep delegation off and the mode ceiling at
            // `normal` until the receiving user opts in.
            allow_remote_delegation: ActiveValue::NotSet,
            max_execution_mode: ActiveValue::NotSet,
            workspace_root: ActiveValue::NotSet,
        };
        peers.insert(peer).await?;
    }
    peers
        .get(&hello.node_id)
        .await?
        .ok_or_else(|| anyhow!("peer vanished after store"))
}

/// Pairs as the ticket redeemer: presents the one-time secret over a bi stream
/// and stores the issuer once it confirms (#3658).
async fn pair_as_redeemer(
    conn: Connection,
    peers: &SqliteKnownPeersRepository,
    endpoint: &Endpoint,
    my_node_id: &str,
    secret: &str,
) -> Result<known_peer::Model> {
    let (mut send, mut recv) = conn.open_bi().await.context("pairing open_bi failed")?;
    let hello = serde_json::to_vec(&build_hello(endpoint, my_node_id, Some(secret)))
        .context("hello serialize failed")?;
    send.write_all(&hello)
        .await
        .context("pairing hello write failed")?;
    send.finish().context("pairing hello finish failed")?;
    let reply_bytes = timeout(READ_TIMEOUT, recv.read_to_end(MAX_HELLO_BYTES))
        .await
        .context("pairing reply timed out")?
        .context("pairing reply read failed")?;
    let reply: Hello = serde_json::from_slice(&reply_bytes).context("issuer hello invalid")?;
    if reply.node_id != conn.remote_id().to_string() {
        return Err(anyhow!(
            "issuer hello node_id does not match the connection"
        ));
    }
    let peer = store_peer(peers, &reply, &[]).await?;
    conn.close(0u8.into(), b"paired");
    Ok(peer)
}

/// Pairs as the ticket issuer: validates the one-time secret (known, unused,
/// unexpired), stores the peer, and confirms (#3658).
async fn pair_as_issuer(
    conn: Connection,
    peers: &SqliteKnownPeersRepository,
    pending: &Mutex<HashMap<String, PendingTicket>>,
    endpoint: &Endpoint,
    my_node_id: &str,
) -> Result<()> {
    let (mut send, mut recv) = conn.accept_bi().await.context("pairing accept_bi failed")?;
    let hello_bytes = timeout(READ_TIMEOUT, recv.read_to_end(MAX_HELLO_BYTES))
        .await
        .context("pairing hello timed out")?
        .context("pairing hello read failed")?;
    let hello: Hello = serde_json::from_slice(&hello_bytes).context("pairing hello invalid")?;
    if hello.node_id != conn.remote_id().to_string() {
        return Err(anyhow!(
            "pairing hello node_id does not match the connection"
        ));
    }
    let secret = hello
        .secret
        .as_deref()
        .ok_or_else(|| anyhow!("unpaired peer presented no ticket secret"))?;
    {
        let mut pending_map = pending.lock().await;
        let entry = pending_map
            .get_mut(secret)
            .ok_or_else(|| anyhow!("unknown ticket secret"))?;
        if entry.used {
            return Err(anyhow!("ticket secret already used"));
        }
        if now_ms() >= entry.expires_at {
            return Err(anyhow!("ticket secret expired"));
        }
        entry.used = true;
    }
    // #3872: persist the socket the peer actually connected from, alongside
    // its self-reported addrs, before storing the record.
    let observed = observed_direct_addrs(&conn);
    store_peer(peers, &hello, &observed).await?;
    let reply = serde_json::to_vec(&build_hello(endpoint, my_node_id, None))
        .context("reply serialize failed")?;
    send.write_all(&reply).await.context("reply write failed")?;
    send.finish().context("reply finish failed")?;
    // The reader closes the connection once it holds the reply: iroh's
    // `Connection::close` may drop data the peer has not delivered to its
    // application yet, so the sender must not close (or drop) first.
    let _ = timeout(CLOSE_WAIT, conn.closed()).await;
    Ok(())
}

/// Handles a connection from an already-paired peer: refresh contact info and
/// confirm (#3658).
async fn handle_paired_conn(
    conn: Connection,
    peers: &SqliteKnownPeersRepository,
    endpoint: &Endpoint,
    my_node_id: &str,
) -> Result<()> {
    let (mut send, mut recv) = conn.accept_bi().await.context("accept_bi failed")?;
    let hello_bytes = timeout(READ_TIMEOUT, recv.read_to_end(MAX_HELLO_BYTES))
        .await
        .context("hello read timed out")?
        .context("hello read failed")?;
    let hello: Hello = serde_json::from_slice(&hello_bytes).context("hello invalid")?;
    if hello.node_id != conn.remote_id().to_string() {
        return Err(anyhow!("hello node_id does not match the connection"));
    }
    // #3872: merge the observed inbound socket address into the stored list
    // so a self-reported list that omits the routable socket cannot make the
    // peer undialable for outbound probes.
    let observed = observed_direct_addrs(&conn);
    let addrs_json = serde_json::to_string(&merge_addrs(&hello.addrs, &observed))
        .context("addrs serialize failed")?;
    peers
        .update_contact(
            &hello.node_id,
            now_ms(),
            &addrs_json,
            hello.relay_url.as_deref(),
        )
        .await?;
    let reply = serde_json::to_vec(&build_hello(endpoint, my_node_id, None))
        .context("reply serialize failed")?;
    send.write_all(&reply).await.context("reply write failed")?;
    send.finish().context("reply finish failed")?;
    // Wait for the dialer to close after it read the reply (see `pair_as_issuer`).
    let _ = timeout(CLOSE_WAIT, conn.closed()).await;
    Ok(())
}

/// Accept loop: gates every incoming connection — paired peers refresh their
/// contact info, unknown peers only pass with a valid one-time ticket, and
/// every other connection is closed (#3658). Remote Session API connections
/// (#3659) bypass the hello exchange and go to the remote handler.
///
/// One task per incoming connection is spawned *before* the QUIC handshake is
/// awaited (iroh's router pattern), so a failed or stalled handshake neither
/// terminates this loop nor blocks it for other peers (#3868). The loop ends
/// only when the endpoint is closed; the `()` return type keeps a future `?`
/// from reintroducing loop exit at compile time.
async fn accept_loop(
    endpoint: Endpoint,
    peers: SqliteKnownPeersRepository,
    pending: Arc<Mutex<HashMap<String, PendingTicket>>>,
    my_node_id: String,
    remote_ctx: Option<Arc<RemoteSessionContext>>,
) {
    loop {
        let incoming = match endpoint.accept().await {
            Some(incoming) => incoming,
            None => return, // endpoint closed
        };
        let peers = peers.clone();
        let pending = pending.clone();
        let endpoint = endpoint.clone();
        let my_node_id = my_node_id.clone();
        let remote_ctx = remote_ctx.clone();
        tokio::spawn(async move {
            handle_incoming(incoming, peers, pending, endpoint, my_node_id, remote_ctx).await;
        });
    }
}

/// One task per incoming connection (#3868): completes the QUIC handshake
/// under `DIAL_TIMEOUT`, then gates the connection — paired peers refresh
/// their contact info, unknown peers only pass with a valid one-time ticket,
/// and remote Session API connections go to the remote handler. Every failure
/// is logged here and dropped; none of them can reach the accept loop.
async fn handle_incoming(
    incoming: Incoming,
    peers: SqliteKnownPeersRepository,
    pending: Arc<Mutex<HashMap<String, PendingTicket>>>,
    endpoint: Endpoint,
    my_node_id: String,
    remote_ctx: Option<Arc<RemoteSessionContext>>,
) {
    let conn = match timeout(DIAL_TIMEOUT, incoming.into_future()).await {
        Ok(Ok(conn)) => conn,
        Ok(Err(e)) => {
            log::warn!("p2p incoming handshake failed: {e:#}");
            return;
        }
        Err(_) => {
            log::warn!("p2p incoming handshake timed out");
            return;
        }
    };
    let peer_node = conn.remote_id().to_string();
    // A failed peer lookup is not "unpaired": log it and refuse the
    // connection; a paired peer's reconnect sweep retries within a minute.
    let known = match peers.get(&peer_node).await {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(e) => {
            log::error!("p2p peer lookup failed for {peer_node}: {e:#}");
            conn.close(0u8.into(), b"lookup-failed");
            return;
        }
    };
    // Remote Session API (#3659): the connection gate only lets
    // already-paired peers through; the per-request permission checks
    // (delegation switch, mode ceiling, workspace root, session
    // ownership) run in the handler.
    if conn.alpn() == REMOTE_ALPN {
        match (remote_ctx, known) {
            (Some(ctx), true) => {
                if let Err(e) = serve_connection(conn, ctx).await {
                    log::debug!("p2p remote session connection from {peer_node} failed: {e:#}");
                }
            }
            _ => {
                conn.close(0u8.into(), b"remote-api-refused");
            }
        }
        return;
    }
    // This task owns the connection until it closes: a slow or stalled peer
    // must not block pairing or reconnects for every other device.
    let result = if known {
        handle_paired_conn(conn, &peers, &endpoint, &my_node_id).await
    } else {
        pair_as_issuer(conn, &peers, &pending, &endpoint, &my_node_id).await
    };
    if let Err(e) = result {
        // The handler drops the connection on error, which closes it.
        log::debug!("p2p rejected connection from {peer_node}: {e:#}");
    }
}

/// Reconnect sweep: every interval, dials every known peer from its stored
/// record so paired devices reconnect without pairing again (#3658).
async fn reconnect_loop(endpoint: Endpoint, peers: SqliteKnownPeersRepository, my_node_id: String) {
    loop {
        tokio::time::sleep(RECONNECT_INTERVAL).await;
        let peer_list = match peers.list().await {
            Ok(list) => list,
            Err(e) => {
                log::debug!("p2p reconnect sweep: peer list failed: {e:#}");
                continue;
            }
        };
        for peer in peer_list {
            if peer.node_id == my_node_id {
                continue;
            }
            match dial_and_exchange(&endpoint, &peers, &peer, &my_node_id).await {
                Ok(()) => log::debug!("p2p reconnected to {}", peer.name),
                Err(e) => log::debug!("p2p reconnect to {} failed: {e:#}", peer.name),
            }
        }
    }
}

/// Dials one known peer from its stored record, exchanges hellos, and refreshes
/// contact info (#3658). Also the reachability probe.
async fn dial_and_exchange(
    endpoint: &Endpoint,
    peers: &SqliteKnownPeersRepository,
    peer: &known_peer::Model,
    my_node_id: &str,
) -> Result<()> {
    let addr = endpoint_addr_from_peer(peer)?;
    let conn = timeout(DIAL_TIMEOUT, endpoint.connect(addr, ALPN))
        .await
        .context("dial timed out")?
        .context("dial failed")?;
    let (mut send, mut recv) = conn.open_bi().await.context("open_bi failed")?;
    let hello = serde_json::to_vec(&build_hello(endpoint, my_node_id, None))
        .context("hello serialize failed")?;
    send.write_all(&hello).await.context("hello write failed")?;
    send.finish().context("hello finish failed")?;
    let reply_bytes = timeout(READ_TIMEOUT, recv.read_to_end(MAX_HELLO_BYTES))
        .await
        .context("reply timed out")?
        .context("reply read failed")?;
    let reply: Hello = serde_json::from_slice(&reply_bytes).context("peer hello invalid")?;
    if reply.node_id != peer.node_id {
        return Err(anyhow!(
            "peer hello node_id does not match the stored record"
        ));
    }
    let addrs_json = serde_json::to_string(&reply.addrs).context("addrs serialize failed")?;
    peers
        .update_contact(
            &peer.node_id,
            now_ms(),
            &addrs_json,
            reply.relay_url.as_deref(),
        )
        .await?;
    conn.close(0u8.into(), b"done");
    Ok(())
}
#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
