//! Message deduplication (#3320 epic): content-level dedup of user prompts,
//! tool/assistant/batch message dedup, and busy-session reply caching with
//! cold-open cache hydration.
//!
//! Split by responsibility (#3442): `harness` (shared builders and the no-op
//! dispatcher), `content_dedup`, `message_kinds_dedup`, `busy_cache`. No
//! sibling test file imports from this module, so there are no re-exports.

mod busy_cache;
mod content_dedup;
mod harness;
mod message_kinds_dedup;
