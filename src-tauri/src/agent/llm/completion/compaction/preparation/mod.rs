//! Compaction request preparation and overflow recovery ladder.
//!
//! # Resume-boundary invariant (must not regress)
//!
//! `split_idx` / `to_id` are chosen by resume-fit selection in `selection` /
//! `trigger`. This module may shrink the **compaction LLM input** (drop older
//! prefix messages, degrade tools, etc.) so the summarizer request fits, but it
//! must **never** move the resume boundary:
//!
//! ```text
//! to_id == messages[split_idx - 1].id   // fixed for the attempt
//! messages[split_idx..]                // live tail after compact
//! ```
//!
//! Fitting the summarizer payload is independent of making the next normal
//! completion fit — that is already decided by resume-fit before prepare runs.
//! See `docs/specs/message-compaction.md` §5.2 step 6.
//!
//! Purposeful modules (split per #3667):
//! - [`types`] — shared request/attempt vocabulary and no-op predicates
//! - [`ladder`] — overflow recovery ladder mechanics and driver
//! - [`parent`] — parent request resolution for manual/preflight compaction
//! - [`session_context`] — epoch-frozen session-context block restoration
//! - [`prepare`] — the prepare orchestration itself
//!
//! The facade re-exports the consumed surface, so `compaction` and `trigger`
//! keep their imports unchanged.

mod ladder;
mod parent;
mod prepare;
mod session_context;
#[cfg(test)]
mod test_support;
mod types;

pub use ladder::advance_compaction_overflow_recovery_step_for_testing;
pub(crate) use ladder::{prepare_compaction_request_with_recovery_ladder, RecoveryLadderScope};
#[cfg(test)]
pub(crate) use types::PreparedCompactionRequest;
pub(crate) use types::{
    should_noop_empty_compaction_delta, PrepareCompactionRequestInput, PreparedCompactionAttempt,
    EMPTY_DELTA_NOOP_ERROR, MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS,
};
