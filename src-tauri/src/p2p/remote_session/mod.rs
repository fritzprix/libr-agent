//! Remote Session API over paired-device P2P streams (#3659).
//!
//! A paired peer can create a session, send a message, read the status and
//! messages, and terminate a session on another paired device. The receiving
//! device controls everything through its `known_peers` record: delegation
//! switch, execution mode ceiling, workspace path limit, and revocation.
//!
//! Layout:
//! - [`protocol`]: the wire messages (one JSON request, one JSON response).
//! - [`handler`]: the receiving side — permission gates, idempotency,
//!   per-peer session ownership.
//! - [`backend`]: the session operations, run through the same service
//!   functions as the HTTP Session API handlers.
//! - [`client`]: the calling side — five operations with reconnect-and-retry
//!   under the same request IDs.

use std::time::Duration;

pub mod backend;
pub mod client;
pub mod handler;
pub mod protocol;

#[cfg(test)]
pub(crate) mod testing;

#[cfg(test)]
mod tests;

/// ALPN of the remote Session API application protocol (#3659). One fresh
/// connection per call, dialed with this ALPN; the receiver routes it away
/// from the pairing/reconnect protocol of #3658.
pub const REMOTE_ALPN: &[u8] = b"libragent-remote/1";

/// Timeout for a remote call dial (#3659).
pub(crate) const REMOTE_DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout for reading the request (receiver) or the response (caller) (#3659).
pub(crate) const REMOTE_READ_TIMEOUT: Duration = Duration::from_secs(10);
