//! Cross-process session ownership in the profile database (#2856).
//!
//! Every GUI process hosts its own backend (#2853, #2855), so the old
//! in-memory ownership map (#2759) was invisible across GUIs: two GUIs on
//! the same profile could open the same session at once. Ownership now
//! lives in the shared profile database (`session_ownership`, migration
//! `m20261116_000050`) and is **GUI-to-GUI only**: the claiming actor is
//! this process's backend run, and claims come from the GUI IPC paths.
//!
//! HTTP callers are outside the ownership model: a Session API caller
//! neither claims a session nor is refused for ownership (any
//! `x-frontend-attachment` header is rejected outright, #2854/#2866). The
//! list routes surface ownership instead — see [`open_elsewhere_ids`] and
//! [`live_owned_ids`].
//!
//! Headless `libragent-cli` (#2703) never starts the backend HTTP server and
//! therefore never initializes this module, so every claim there is a
//! no-op: headless code paths skip ownership entirely.
//!
//! Liveness: an owned row is live while its heartbeat is fresh
//! ([`STALE_AFTER`]); each backend process refreshes the heartbeats of the
//! sessions it owns every [`HEARTBEAT_INTERVAL`]. A row whose pid is
//! definitively gone — or whose pid now belongs to a process with a
//! different OS start marker (pid reuse) — is dead at once, so a crashed
//! GUI releases its sessions without waiting for the heartbeat to lapse.
//! An owner whose heartbeat lapses loses the lock even while its process
//! exists: that is the hung-owner path. A row owned by this very run is
//! live without any probe (#2856 G1.2).
//!
//! When a lock is taken from under its owner (a takeover while the owner
//! was hung), the previous owner notices on its next heartbeat, forgets
//! the session, and stops its local run.

mod heartbeat;
mod identity;
mod liveness;
mod queries;
mod store;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use heartbeat::heartbeat_once;
pub use heartbeat::spawn_heartbeat_loop;
pub use identity::{
    reject_attachment_header, stale_before_ms, HttpRefusal, RunIdentity, HEARTBEAT_INTERVAL,
    OPEN_ELSEWHERE_MESSAGE, STALE_AFTER,
};
pub use queries::{live_owned_ids, open_elsewhere_ids};
pub use store::{claim, claim_by, init, owner, owner_of, release_by, release_session};
#[cfg(test)]
pub(crate) use tests::{backdate_row, live_foreign_identity, shared_test_store};
