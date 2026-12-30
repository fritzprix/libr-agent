//! One-time pairing tickets (#3658).
//!
//! A ticket carries the issuer's node ID, its direct addresses, the relay URL
//! when the issuer's endpoint has one (#3873), a random one-time secret, and
//! an expiry time. The ticket string is `libragent-p2p:1:<base64url of the JSON payload>`
//! and is exchanged out-of-band (QR code, copy-paste, ...).

use anyhow::{Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};

/// Prefix of an encoded pairing ticket string.
pub const TICKET_PREFIX: &str = "libragent-p2p:1:";

/// Payload of a one-time pairing ticket (#3658).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PairingTicket {
    /// Issuer node ID (the Ed25519 public key in its string form).
    pub node_id: String,
    /// Direct socket addresses of the issuer, as strings.
    pub addrs: Vec<String>,
    /// Relay URL of the issuer's endpoint, when it has one (built-in default
    /// or custom relay, #3873).
    pub relay_url: Option<String>,
    /// Random one-time secret, hex.
    pub secret: String,
    /// Expiry as Unix milliseconds.
    pub expires_at: i64,
}

impl PairingTicket {
    /// Encodes the ticket for out-of-band exchange.
    pub fn encode(&self) -> Result<String> {
        let json = serde_json::to_string(self).context("ticket serialize failed")?;
        Ok(format!(
            "{TICKET_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(json)
        ))
    }

    /// Decodes a ticket string, checking the prefix and the JSON shape.
    pub fn decode(text: &str) -> Result<Self> {
        let payload = text
            .strip_prefix(TICKET_PREFIX)
            .ok_or_else(|| anyhow::anyhow!("not a LibrAgent P2P pairing ticket"))?;
        let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(payload)
            .context("ticket base64 decode failed")?;
        let ticket: PairingTicket =
            serde_json::from_slice(&json).context("ticket JSON decode failed")?;
        Ok(ticket)
    }

    /// True when the ticket has passed its expiry (`now_ms`, Unix ms).
    pub fn is_expired(&self, now_ms: i64) -> bool {
        now_ms >= self.expires_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> PairingTicket {
        PairingTicket {
            node_id: "abc123".to_string(),
            addrs: vec!["127.0.0.1:7777".to_string()],
            relay_url: Some("https://relay.example".to_string()),
            secret: "deadbeef".to_string(),
            expires_at: 2000,
        }
    }

    #[test]
    fn ticket_round_trips_through_its_string_form() {
        let ticket = sample();
        let text = ticket.encode().unwrap();
        assert!(text.starts_with(TICKET_PREFIX));
        assert_eq!(PairingTicket::decode(&text).unwrap(), ticket);
    }

    #[test]
    fn foreign_strings_are_rejected() {
        assert!(PairingTicket::decode("not-a-ticket").is_err());
        assert!(PairingTicket::decode(&format!("{TICKET_PREFIX}!!!!")).is_err());
    }

    #[test]
    fn expiry_check_is_inclusive_at_the_boundary() {
        let ticket = sample();
        assert!(!ticket.is_expired(1999));
        assert!(ticket.is_expired(2000));
        assert!(ticket.is_expired(2001));
    }
}
