//! `tool__selectTools` — per-session narrowing of the tool allowlists (#3519).
//!
//! The persisted session override is the single source of truth: every consumer
//! (`load_session_tool_access`, `ensure_configured_proxy`,
//! `apply_session_tool_override`) reads it back from the session row. This
//! module validates a request, merges it field by field into the stored
//! override, persists it, and invalidates the caches that would otherwise keep
//! serving the previous tool list.
//!
//! Split by concern (issue #3674):
//!
//! - [`selection`] — argument parsing, alias canonicalization, and validation
//!   of a `tool__selectTools` request against the registered servers
//! - [`apply`] — merging a validated selection into the stored override,
//!   persisting it, and rebuilding the session's tool caches
//! - [`handler`] — the `tool__selectTools` entry point and the approval preview
//! - [`test_support`] — shared fixtures for the tests

pub use handler::select_tools;

pub(crate) use apply::apply_or_reset_session_tool_override;
pub(crate) use handler::approval_preview;
pub use handler::TOOL_NAME;

mod apply;
mod handler;
mod selection;
#[cfg(test)]
mod test_support;
