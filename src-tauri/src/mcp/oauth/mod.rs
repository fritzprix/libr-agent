//! OAuth 2.1 Authorization Code Grant with PKCE implementation
//!
//! Implements RFC 7636 (PKCE), RFC 8414 (Discovery), and RFC 7591 (Dynamic Registration)
//!
//! Module map:
//! - [`flow`]: single-flight authorization slot, cancellation contract, and
//!   last terminal outcome per server (#3040)
//! - [`validation`]: HTTPS/private-host endpoint validation and constant-time
//!   comparison
//! - [`manager`]: `OAuthManager` — endpoint discovery, authorization URL with
//!   PKCE, and authorization-code exchange
//! - [`callback`]: loopback callback listener, request parsing, and the
//!   browser-facing response rendering

use std::time::Duration;

mod callback;
mod flow;
mod manager;
mod validation;

pub use flow::{
    begin_oauth_flow, cancel_oauth_flow, clear_oauth_flow_last_outcome, end_oauth_flow,
    finish_oauth_flow, is_oauth_flow_active, record_oauth_flow_outcome,
    take_oauth_flow_last_outcome, OAuthFlowEndedPayload, AUTH_ERROR_PREFIX_CANCELLED,
    AUTH_ERROR_PREFIX_TIMEOUT,
};
pub use manager::{OAuthEndpoints, OAuthManager};

pub const DEFAULT_CALLBACK_PORT: u16 = 14207;
pub const DEFAULT_CALLBACK_URL: &str = "http://localhost:14207/callback";
/// How long the loopback listener waits for a provider callback (#3040).
pub const OAUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
