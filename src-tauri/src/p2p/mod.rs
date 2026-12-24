//! Embedded iroh P2P transport for device pairing (#3658).
//!
//! Each device keeps one persistent Ed25519 key pair. Two devices pair with a
//! one-time pairing ticket and store each other in the `known_peers` table,
//! including their last known addresses and relay URL, so they reconnect after
//! a restart without pairing again. The transport accepts connections only from
//! paired peers. Public relays are disabled; one custom relay URL can be set
//! through the `p2p.customRelayUrl` setting.
//!
//! On top of the pairing transport, [`remote_session`] (#3659) lets a paired
//! peer run Session API operations on this device over its own ALPN, subject
//! to the per-peer permissions in `known_peers`.

pub mod device_key;
pub mod model_settings_import;
#[cfg(test)]
mod model_settings_import_tests;
pub mod remote_session;
pub mod service;
pub mod ticket;

pub use device_key::load_or_create_device_key;
pub use service::P2pService;
pub use ticket::PairingTicket;

/// ALPN for the LibrAgent P2P protocol.
pub const ALPN: &[u8] = b"libragent-p2p/1";

/// Setting key for the optional custom relay URL (#3658).
pub const CUSTOM_RELAY_SETTING_KEY: &str = "p2p.customRelayUrl";
