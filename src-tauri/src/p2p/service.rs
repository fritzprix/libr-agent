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
use crate::p2p::{ALPN, CUSTOM_RELAY_SETTING_KEY};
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
}

impl P2pService {
    /// Starts the P2P endpoint for the GUI app: persistent device key, no
    /// public relays, optional custom relay from `p2p.customRelayUrl`, and the
    /// accept/reconnect background tasks (#3658).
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
        let peers = SqliteKnownPeersRepository::new(db.clone());
        let relay_mode = Self::relay_mode(&SqliteSettingsRepository::new(db)).await?;
        // `presets::Minimal` sets only the mandatory crypto provider. The
        // `N0` preset would additionally publish to and resolve from
        // n0.computer's DNS address-lookup servers (iroh 1.7.0
        // `endpoint/presets.rs`), which the no-public-infrastructure policy
        // of #3658 rules out; the relay policy is explicit via `relay_mode`.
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

    /// The relay mode from the `p2p.customRelayUrl` setting: public relays are
    /// disabled unless a custom relay URL is set (#3658).
    async fn relay_mode(settings: &SqliteSettingsRepository) -> Result<RelayMode> {
        let stored = match settings.get(CUSTOM_RELAY_SETTING_KEY).await? {
            Some(model) => model.value,
            None => return Ok(RelayMode::Disabled),
        };
        let Some(url) = Self::relay_url_from_stored(&stored) else {
            return Ok(RelayMode::Disabled);
        };
        let relay: RelayUrl = url
            .parse()
            .with_context(|| format!("p2p.customRelayUrl is not a valid relay URL: {url}"))?;
        Ok(RelayMode::custom([relay]))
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
    /// direct addresses, and the custom relay URL when set (#3658).
    pub async fn generate_ticket(&self) -> Result<PairingTicket> {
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
/// addresses (#3872): the Hello entries stay first and unchanged, unseen
/// observed addresses are appended, and the combined list is bounded by
/// `MAX_STORED_ADDRS`.
fn merge_addrs(hello_addrs: &[String], observed: &[SocketAddr]) -> Vec<String> {
    let mut merged = hello_addrs.to_vec();
    for addr in observed {
        let text = addr.to_string();
        if !merged.iter().any(|existing| existing == &text) {
            merged.push(text);
        }
    }
    merged.truncate(MAX_STORED_ADDRS);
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
mod tests {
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
        let svc = P2pService::bind(key.clone(), db.clone()).await.unwrap();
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
        let b2 = P2pService::bind(b_key, b_db).await.unwrap();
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

    /// #3872: the merge keeps the self-reported addrs first and unchanged,
    /// appends unseen observed socket addresses exactly once, and bounds the
    /// total at `MAX_STORED_ADDRS`.
    #[test]
    fn merge_addrs_keeps_hello_first_appends_observed_and_bounds() {
        let hello = vec!["10.0.0.1:7000".to_string(), "10.0.0.2:7000".to_string()];
        let observed = vec![
            // Already self-reported: must not be appended twice.
            "10.0.0.2:7000".parse::<SocketAddr>().unwrap(),
            "192.168.1.5:51234".parse::<SocketAddr>().unwrap(),
        ];
        assert_eq!(
            merge_addrs(&hello, &observed),
            vec!["10.0.0.1:7000", "10.0.0.2:7000", "192.168.1.5:51234"]
        );

        // A churny peer cannot grow the record past the bound.
        let many: Vec<String> = (0..30).map(|i| format!("10.0.0.{i}:7000")).collect();
        let extra = vec!["172.16.0.9:1234".parse::<SocketAddr>().unwrap()];
        let merged = merge_addrs(&many, &extra);
        assert_eq!(merged.len(), MAX_STORED_ADDRS);
        assert_eq!(&merged[..MAX_STORED_ADDRS], &many[..MAX_STORED_ADDRS]);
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
        let c_ips: Vec<std::net::IpAddr> =
            c.endpoint.addr().ip_addrs().map(|addr| addr.ip()).collect();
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
}
