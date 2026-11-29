//! Loopback WebSocket bridge for the LibrAgent Chrome MV3 extension (Load unpacked / Store).
//!
//! Session routing is explicit at `browser__createSession` via `browser=sidecar|userChrome`.
//! There is no silent auto-fallback between everyday Chrome and the sticky sidecar.

mod bridge;
mod messages;

pub use bridge::{page_state_from_extension_tab, ExtensionBridge};
pub use messages::{
    decode_reply, decode_request, resolve_backend_mode, resolve_bridge_port, resolve_bridge_token,
    ExtensionBridgeStatus, ExtensionMethod, ExtensionReply, ExtensionRequest, ExtensionTabState,
    DEFAULT_BRIDGE_PORT, DEV_BRIDGE_TOKEN,
};

/// Start this process's extension bridge (idempotent).
///
/// Each backend binds its own loopback port, falling back from
/// [`DEFAULT_BRIDGE_PORT`] when the preferred port is taken (#2858).
pub fn ensure_started() {
    ExtensionBridge::global().ensure_started();
}

pub fn status() -> ExtensionBridgeStatus {
    ExtensionBridge::global().status()
}

pub fn is_connected() -> bool {
    ExtensionBridge::global().is_connected()
}
