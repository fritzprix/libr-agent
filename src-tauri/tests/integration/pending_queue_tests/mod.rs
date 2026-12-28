//! Pending-queue behavior (#2772, epic #3320): claim/promote FIFO batches,
//! repository ordering and strip protection, the in-memory `PendingEventManager`
//! units, busy-session append/inject deferral, tool-result duration recording,
//! and concurrent enqueue/remove sequences.
//!
//! Split by responsibility (#3442): `harness` (shared builders and the no-op
//! dispatcher), `claim_and_merge`, `repository_and_strip`, `event_manager_units`,
//! `busy_and_append`, `tool_duration`, `concurrency`. No sibling test file
//! imports from this module, so there are no re-exports.

mod busy_and_append;
mod claim_and_merge;
mod concurrency;
mod event_manager_units;
mod harness;
mod http_tier_plumbing;
mod repository_and_strip;
mod tool_duration;
