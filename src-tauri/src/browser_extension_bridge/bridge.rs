//! In-process Chrome MV3 extension WebSocket bridge (loopback only).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use log::{info, warn};
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex, RwLock};
use uuid::Uuid;
use warp::ws::{Message, WebSocket};
use warp::Filter;

use super::messages::{
    decode_reply, resolve_backend_mode, resolve_bridge_port, resolve_bridge_token, token_hint,
    BridgeQuery, ExtensionBridgeStatus, ExtensionMethod, ExtensionReply, ExtensionRequest,
    ExtensionTabState, DEFAULT_RPC_TIMEOUT_SECS,
};
use crate::browser_sidecar::{HistoryNavigationStatus, PageState};

static GLOBAL_BRIDGE: OnceLock<ExtensionBridge> = OnceLock::new();

struct PendingSlot {
    sender: oneshot::Sender<Result<Value, String>>,
}

struct BridgeInner {
    connected: AtomicBool,
    /// Bound port after [`ExtensionBridge::serve`]; preferred port until then.
    port: AtomicU16,
    token: String,
    /// Active outbound sink to the single connected extension.
    outbound: Mutex<Option<futures::stream::SplitSink<WebSocket, Message>>>,
    pending: dashmap::DashMap<String, PendingSlot>,
    /// session_id → last known tab id (informational; tabs owned by extension).
    session_tabs: RwLock<HashMap<String, i64>>,
    started: AtomicBool,
}

/// Cloneable handle to the process-wide extension bridge.
#[derive(Clone)]
pub struct ExtensionBridge {
    inner: Arc<BridgeInner>,
}

impl ExtensionBridge {
    fn new(port: u16, token: String) -> Self {
        Self {
            inner: Arc::new(BridgeInner {
                connected: AtomicBool::new(false),
                port: AtomicU16::new(port),
                token,
                outbound: Mutex::new(None),
                pending: dashmap::DashMap::new(),
                session_tabs: RwLock::new(HashMap::new()),
                started: AtomicBool::new(false),
            }),
        }
    }

    pub fn global() -> ExtensionBridge {
        GLOBAL_BRIDGE
            .get_or_init(|| {
                let port = resolve_bridge_port();
                let token = resolve_bridge_token();
                ExtensionBridge::new(port, token)
            })
            .clone()
    }

    /// Idempotent: spawn the loopback WS server once.
    ///
    /// The serve loop needs a Tokio runtime. Most callers are already inside
    /// one (async Tauri commands, tokio tests); the synchronous Tauri setup
    /// closure that builds `InteractiveBrowserServer` is not. There the loop
    /// gets its own thread with a small runtime instead of panicking on a
    /// bare `tokio::spawn` (#3344).
    pub fn ensure_started(&self) {
        if self
            .inner
            .started
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let bridge = self.clone();
        let preferred_port = self.inner.port.load(Ordering::SeqCst);
        let serve = async move {
            let bridge_for_reset = bridge.clone();
            if let Err(error) = bridge.serve(preferred_port).await {
                warn!("Extension bridge server exited: {error}");
                bridge_for_reset
                    .inner
                    .started
                    .store(false, Ordering::SeqCst);
                bridge_for_reset
                    .inner
                    .connected
                    .store(false, Ordering::SeqCst);
            }
        };

        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(serve);
            }
            Err(_) => {
                let bridge_for_startup = self.clone();
                let spawned = std::thread::Builder::new()
                    .name("extension-bridge".to_string())
                    .spawn(move || {
                        let runtime = match tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                        {
                            Ok(runtime) => runtime,
                            Err(error) => {
                                warn!("Extension bridge runtime failed to start: {error}");
                                bridge_for_startup
                                    .inner
                                    .started
                                    .store(false, Ordering::SeqCst);
                                return;
                            }
                        };
                        runtime.block_on(serve);
                    });
                if spawned.is_err() {
                    warn!("Extension bridge thread failed to start");
                    self.inner.started.store(false, Ordering::SeqCst);
                }
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.inner.connected.load(Ordering::SeqCst)
    }

    pub fn status(&self) -> ExtensionBridgeStatus {
        ExtensionBridgeStatus {
            connected: self.is_connected(),
            port: self.inner.port.load(Ordering::SeqCst),
            token_hint: token_hint(&self.inner.token),
            backend_mode: resolve_backend_mode(),
        }
    }

    pub async fn create_session(&self, session_id: &str, url: &str) -> Result<PageState, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::CreateSession,
                json!({
                    "sessionId": session_id,
                    "url": url,
                }),
            )
            .await?;
        let state = parse_tab_state(result)?;
        if let Some(tab_id) = state.tab_id {
            let mut map = self.inner.session_tabs.write().await;
            map.insert(session_id.to_string(), tab_id);
        }
        Ok(page_state_from_tab(state))
    }

    pub async fn navigate(&self, session_id: &str, url: &str) -> Result<PageState, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::Navigate,
                json!({
                    "sessionId": session_id,
                    "url": url,
                }),
            )
            .await?;
        let state = parse_tab_state(result)?;
        if let Some(tab_id) = state.tab_id {
            let mut map = self.inner.session_tabs.write().await;
            map.insert(session_id.to_string(), tab_id);
        }
        Ok(page_state_from_tab(state))
    }

    pub async fn close_session(&self, session_id: &str) -> Result<(), String> {
        if !self.is_connected() {
            // Extension already gone — treat as closed.
            let mut map = self.inner.session_tabs.write().await;
            map.remove(session_id);
            return Ok(());
        }
        let _ = self
            .rpc(
                ExtensionMethod::CloseSession,
                json!({ "sessionId": session_id }),
            )
            .await?;
        let mut map = self.inner.session_tabs.write().await;
        map.remove(session_id);
        Ok(())
    }

    pub async fn get_state(&self, session_id: &str) -> Result<PageState, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::GetState,
                json!({ "sessionId": session_id }),
            )
            .await?;
        Ok(page_state_from_tab(parse_tab_state(result)?))
    }

    /// Run arbitrary page JS in the extension-owned tab (MAIN world).
    pub async fn evaluate(&self, session_id: &str, script: &str) -> Result<String, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::Evaluate,
                json!({
                    "sessionId": session_id,
                    "script": script,
                }),
            )
            .await?;
        Ok(stringify_evaluate_result(result))
    }

    /// Click a DOM element by CSS selector (injected function — not page `eval`).
    pub async fn click_element(&self, session_id: &str, selector: &str) -> Result<String, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::ClickElement,
                json!({
                    "sessionId": session_id,
                    "selector": selector,
                }),
            )
            .await?;
        Ok(stringify_evaluate_result(result))
    }

    /// Type into an input/textarea/contenteditable by CSS selector (CSP-safe inject).
    pub async fn input_text(
        &self,
        session_id: &str,
        selector: &str,
        text: &str,
    ) -> Result<String, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::InputText,
                json!({
                    "sessionId": session_id,
                    "selector": selector,
                    "text": text,
                }),
            )
            .await?;
        Ok(stringify_evaluate_result(result))
    }

    pub async fn go_back(&self, session_id: &str) -> Result<PageState, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(ExtensionMethod::GoBack, json!({ "sessionId": session_id }))
            .await?;
        Ok(page_state_from_tab(parse_tab_state(result)?))
    }

    pub async fn go_forward(&self, session_id: &str) -> Result<PageState, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        let result = self
            .rpc(
                ExtensionMethod::GoForward,
                json!({ "sessionId": session_id }),
            )
            .await?;
        Ok(page_state_from_tab(parse_tab_state(result)?))
    }

    /// Capture the visible tab as standard base64 PNG (no data-URL prefix).
    /// `full_page` is accepted for API parity; the MV3 bridge currently captures
    /// the visible viewport only and may return a warning in the RPC payload.
    pub async fn take_screenshot(
        &self,
        session_id: &str,
        full_page: bool,
    ) -> Result<String, String> {
        if !self.is_connected() {
            return Err("Chrome extension bridge is not connected".to_string());
        }
        if full_page {
            warn!(
                "Chrome extension bridge ignores fullPage for session {session_id}; capturing viewport only"
            );
        }
        let result = self
            .rpc(
                ExtensionMethod::TakeScreenshot,
                json!({
                    "sessionId": session_id,
                    "fullPage": full_page,
                }),
            )
            .await?;
        match result {
            Value::String(data) => Ok(strip_data_url_base64(&data)),
            other => {
                if let Some(warning) = other.get("warning").and_then(|v| v.as_str()) {
                    warn!("Extension screenshot warning: {warning}");
                }
                other
                    .get("base64")
                    .and_then(|v| v.as_str())
                    .map(strip_data_url_base64)
                    .ok_or_else(|| {
                        format!(
                            "Invalid extension screenshot payload: expected string or {{base64}}, got {other}"
                        )
                    })
            }
        }
    }

    async fn rpc(&self, method: ExtensionMethod, params: Value) -> Result<Value, String> {
        let id = Uuid::new_v4().to_string();
        let request = ExtensionRequest {
            id: id.clone(),
            method: method.as_str().to_string(),
            params,
        };
        let payload = serde_json::to_string(&request)
            .map_err(|e| format!("Failed to encode extension bridge request: {e}"))?;

        let (tx, rx) = oneshot::channel();
        self.inner
            .pending
            .insert(id.clone(), PendingSlot { sender: tx });

        {
            let mut outbound = self.inner.outbound.lock().await;
            let Some(sink) = outbound.as_mut() else {
                self.inner.pending.remove(&id);
                return Err("Chrome extension bridge is not connected".to_string());
            };
            if let Err(error) = sink.send(Message::text(payload)).await {
                self.inner.pending.remove(&id);
                self.mark_disconnected().await;
                return Err(format!("Failed to send to Chrome extension: {error}"));
            }
        }

        let timeout = Duration::from_secs(DEFAULT_RPC_TIMEOUT_SECS);
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => {
                self.inner.pending.remove(&id);
                Err("Extension bridge response channel closed unexpectedly".to_string())
            }
            Err(_) => {
                self.inner.pending.remove(&id);
                Err(format!(
                    "Chrome extension did not respond within {}s for {}",
                    DEFAULT_RPC_TIMEOUT_SECS,
                    method.as_str()
                ))
            }
        }
    }

    async fn serve(self, preferred_port: u16) -> Result<(), String> {
        let bridge = self.clone();
        let expected_token = self.inner.token.clone();

        let ws_route = warp::path("extension-bridge")
            .and(warp::ws())
            .and(warp::query::<BridgeQuery>())
            .and(warp::any().map(move || bridge.clone()))
            .and(warp::any().map(move || expected_token.clone()))
            .map(
                |ws: warp::ws::Ws,
                 query: BridgeQuery,
                 bridge: ExtensionBridge,
                 expected_token: String| {
                    ws.on_upgrade(move |socket| async move {
                        handle_socket(socket, query, bridge, expected_token).await;
                    })
                },
            );

        let health = warp::path("extension-bridge")
            .and(warp::path("health"))
            .and(warp::get())
            .map(|| warp::reply::with_status("ok", warp::http::StatusCode::OK));

        let routes = ws_route.or(health);

        let max_attempts = 10u16;
        let std_listener = bind_first_available_bridge_listener(preferred_port, max_attempts)?;
        let bound_port = std_listener
            .local_addr()
            .map_err(|e| format!("Failed to read extension bridge port: {e}"))?
            .port();
        self.inner.port.store(bound_port, Ordering::SeqCst);
        persist_extension_bridge_port(bound_port);
        info!(
            "Chrome extension bridge listening on ws://127.0.0.1:{bound_port}/extension-bridge (token hint: {})",
            token_hint(&self.inner.token)
        );

        std_listener
            .set_nonblocking(true)
            .map_err(|e| format!("Failed to set extension bridge listener non-blocking: {e}"))?;
        let listener = tokio::net::TcpListener::from_std(std_listener)
            .map_err(|e| format!("Failed to adopt extension bridge listener: {e}"))?;
        let incoming = futures::stream::unfold(listener, |listener| async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _addr)) => {
                        let _ = stream.set_nodelay(true);
                        break Some((Ok::<_, std::io::Error>(stream), listener));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        warn!("Extension bridge accept failed, stopping server: {e}");
                        break None;
                    }
                }
            }
        });
        warp::serve(routes).serve_incoming(incoming).await;
        Err(format!(
            "Chrome extension bridge server on 127.0.0.1:{bound_port} stopped"
        ))
    }

    async fn mark_disconnected(&self) {
        self.inner.connected.store(false, Ordering::SeqCst);
        {
            let mut outbound = self.inner.outbound.lock().await;
            *outbound = None;
        }
        // Fail any in-flight RPCs.
        let keys: Vec<String> = self
            .inner
            .pending
            .iter()
            .map(|entry| entry.key().clone())
            .collect();
        for key in keys {
            if let Some((_, slot)) = self.inner.pending.remove(&key) {
                let _ = slot
                    .sender
                    .send(Err("Chrome extension disconnected".to_string()));
            }
        }
    }
}

/// Bind the first free loopback port in `preferred..preferred + max_attempts`
/// (same pattern as the HTTP server in `server/mod.rs`, #2858).
fn bind_first_available_bridge_listener(
    preferred_port: u16,
    max_attempts: u16,
) -> Result<std::net::TcpListener, String> {
    for offset in 0..max_attempts {
        let attempt_port = preferred_port.saturating_add(offset);
        match std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, attempt_port)) {
            Ok(listener) => {
                if attempt_port != preferred_port {
                    warn!(
                        "Extension bridge port {preferred_port} was in use; falling back to {attempt_port}"
                    );
                }
                return Ok(listener);
            }
            Err(e) => {
                log::debug!("Extension bridge port {attempt_port} unavailable: {e}");
            }
        }
    }
    Err(format!(
        "Failed to bind Chrome extension bridge on port range {}..{}",
        preferred_port,
        preferred_port.saturating_add(max_attempts)
    ))
}

fn home_extension_bridge_port_file(home: &std::path::Path, pid: u32) -> std::path::PathBuf {
    home.join(".libragent")
        .join(format!("extension_bridge_port.{pid}"))
}

fn should_persist_home_extension_bridge_port(data_dir_override: Option<&std::ffi::OsStr>) -> bool {
    data_dir_override.is_none_or(|value| value.is_empty())
}

fn persist_extension_bridge_port(port: u16) {
    if !should_persist_home_extension_bridge_port(std::env::var_os("LIBRAGENT_DATA_DIR").as_deref())
    {
        return;
    }
    let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) else {
        return;
    };
    let path = home_extension_bridge_port_file(std::path::Path::new(&home), std::process::id());
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(error) = std::fs::write(&path, port.to_string()) {
        warn!(
            "Failed to persist extension bridge port to {}: {error}",
            path.display()
        );
    }
}

async fn handle_socket(
    socket: WebSocket,
    query: BridgeQuery,
    bridge: ExtensionBridge,
    expected_token: String,
) {
    let provided = query.token.unwrap_or_default();
    // MVP: accept empty token only when expecting the fixed dev token (first-connection ease),
    // otherwise require an exact match.
    let token_ok = provided == expected_token
        || (provided.is_empty() && expected_token == super::messages::DEV_BRIDGE_TOKEN);
    if !token_ok {
        warn!("Rejected Chrome extension bridge connection: invalid token");
        let mut socket = socket;
        let _ = socket
            .send(Message::close_with(4001u16, "invalid token"))
            .await;
        return;
    }

    // Single-client: replace any existing connection.
    {
        let mut outbound = bridge.inner.outbound.lock().await;
        if outbound.is_some() {
            warn!("Replacing existing Chrome extension bridge connection");
        }
        *outbound = None;
    }

    let (sink, mut stream) = socket.split();
    {
        let mut outbound = bridge.inner.outbound.lock().await;
        *outbound = Some(sink);
    }
    bridge.inner.connected.store(true, Ordering::SeqCst);
    info!("Chrome extension connected to bridge");

    while let Some(message_result) = stream.next().await {
        let message = match message_result {
            Ok(m) => m,
            Err(error) => {
                warn!("Chrome extension WebSocket read error: {error}");
                break;
            }
        };

        if message.is_close() {
            break;
        }
        if !message.is_text() {
            continue;
        }

        let text = match message.to_str() {
            Ok(t) => t,
            Err(_) => continue,
        };

        match decode_reply(text) {
            Ok(reply) => complete_pending(&bridge, reply),
            Err(error) => warn!("Ignoring invalid extension reply: {error}"),
        }
    }

    bridge.mark_disconnected().await;
    info!("Chrome extension disconnected from bridge");
}

fn complete_pending(bridge: &ExtensionBridge, reply: ExtensionReply) {
    let Some(id) = reply.id.clone() else {
        warn!("Extension reply missing id; ignoring");
        return;
    };
    let Some((_, slot)) = bridge.inner.pending.remove(&id) else {
        warn!("No pending RPC for extension reply id {id}");
        return;
    };

    let result = if reply.ok {
        Ok(reply.result.unwrap_or(Value::Null))
    } else {
        Err(reply
            .error
            .unwrap_or_else(|| "Chrome extension reported an error".to_string()))
    };
    let _ = slot.sender.send(result);
}

fn parse_tab_state(value: Value) -> Result<ExtensionTabState, String> {
    serde_json::from_value(value).map_err(|e| format!("Invalid extension tab state payload: {e}"))
}

/// Map extension tab payload into the shared [`PageState`] contract (incl. history status).
pub fn page_state_from_extension_tab(state: ExtensionTabState) -> PageState {
    let navigation_status = match state
        .navigation_status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some("navigated") => Some(HistoryNavigationStatus::Navigated),
        Some("noHistoryEntry") => Some(HistoryNavigationStatus::NoHistoryEntry),
        Some("blockedInterstitial") => Some(HistoryNavigationStatus::BlockedInterstitial),
        Some(other) => {
            warn!("Unknown extension navigationStatus '{other}'; treating as unset");
            None
        }
        None => None,
    };

    let navigation_message = match (&navigation_status, state.navigation_message) {
        (_, Some(msg)) => Some(msg),
        (Some(_), None) => None,
        // create/navigate/getState: keep a stable backend label for logs/UI.
        (None, None) => Some("Opened via Chrome extension bridge".to_string()),
    };

    PageState {
        url: state.url,
        title: state.title,
        classification: None,
        navigation_status,
        navigation_message,
    }
}

fn page_state_from_tab(state: ExtensionTabState) -> PageState {
    page_state_from_extension_tab(state)
}

fn stringify_evaluate_result(value: Value) -> String {
    match value {
        Value::String(s) => s,
        Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}

fn strip_data_url_base64(raw: &str) -> String {
    if let Some(idx) = raw.find("base64,") {
        raw[idx + "base64,".len()..].to_string()
    } else {
        raw.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn occupied_bridge_port_falls_back_to_next_free() {
        let first = bind_first_available_bridge_listener(0, 1).expect("seed bind");
        let first_port = first.local_addr().unwrap().port();
        let second = bind_first_available_bridge_listener(first_port, 10).expect("fallback bind");
        let second_port = second.local_addr().unwrap().port();
        assert_ne!(first_port, second_port);
        assert!(second_port > first_port);
    }

    #[test]
    fn home_extension_bridge_port_file_is_per_process() {
        let path = home_extension_bridge_port_file(std::path::Path::new("/home/u"), 4242);
        assert_eq!(
            path,
            std::path::PathBuf::from("/home/u/.libragent/extension_bridge_port.4242")
        );
        assert!(should_persist_home_extension_bridge_port(None));
        assert!(!should_persist_home_extension_bridge_port(Some(
            OsStr::new("/tmp/isolated")
        )));
    }

    #[test]
    fn ensure_started_serves_health_without_tokio_runtime() {
        // Keep the persisted port file out of the real home directory.
        let data_dir =
            std::env::temp_dir().join(format!("libragent-bridge-sync-test-{}", std::process::id()));
        std::fs::create_dir_all(&data_dir).expect("create temp data dir");
        std::env::set_var("LIBRAGENT_DATA_DIR", &data_dir);

        // A plain #[test] runs outside any Tokio runtime, so this exercises
        // the synchronous thread + current_thread runtime fallback (#3344).
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "this test must not run inside a Tokio runtime"
        );

        let bridge = ExtensionBridge::new(0, "test-token".to_string());
        bridge.ensure_started();

        // serve() stores the OS-assigned port once the listener is bound.
        let port = (0..400)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(25));
                let bound = bridge.inner.port.load(Ordering::SeqCst);
                (bound != 0).then_some(bound)
            })
            .expect("extension bridge did not bind within 10s");

        // The health endpoint answers over loopback HTTP (raw TCP keeps the
        // test dependency-free).
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port))
            .unwrap_or_else(|error| panic!("connect to bridge on port {port}: {error}"));
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        write!(
            stream,
            "GET /extension-bridge/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .expect("write health request");
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .expect("read health response");
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "unexpected health response: {response}"
        );
        assert!(response.contains("\r\n\r\nok"), "health body: {response}");

        // Best-effort cleanup: if an env-var race with another test let
        // serve() persist the port file into the real home, remove it again.
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            let port_file =
                home_extension_bridge_port_file(std::path::Path::new(&home), std::process::id());
            let _ = std::fs::remove_file(port_file);
        }
    }
}
