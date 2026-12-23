//! Lazy `file://` media hydration for the Rust LLM path (#3316).
//!
//! Tool results externalize inline image/audio bytes under
//! `<workspace>/.libragent/tool-results/media/` with `data: None` and
//! `uri: Some("file:///...")` so SQLite and IPC stay lean. Before `convert::chat_request`
//! builds the outbound provider payload, this module reads workspace-scoped
//! `file://` URIs back into base64 `data` while keeping `uri` intact for
//! `media_assist_fallback`.
//!
//! Hydration is append-only (#3500): every media message is hydrated on every
//! turn and historical media is never rewritten into text summaries. Stored
//! media is immutable (content-addressed or UUID-named under
//! `.libragent/tool-results/media/`), so the outbound prefix stays
//! byte-identical across turns and the provider prompt cache survives. Media
//! leaves the prompt only when compaction rebuilds the prefix (summary +
//! retained tail) — the single intentional cache-invalidation point.
//!
//! Split by concern (issue #3672):
//!
//! - [`budget`] — counting and capping outbound media parts to
//!   [`MAX_LIVE_MEDIA_ITEMS`] (#3500)
//! - [`data_uri`] — RFC 2397 `data:` URI base64 payload extraction
//! - [`hydration`] — reading `file://` and `data:` URIs back into inline base64
//! - [`video_cap`] — converting or stripping oversized video parts before
//!   hydration reads their bytes (#3758)
//! - [`test_support`] — shared message fixture builder for the tests

pub(crate) use budget::{cap_media_items_to_budget, count_media_items, MAX_LIVE_MEDIA_ITEMS};
pub(super) use hydration::hydrate_messages_media;
pub(super) use video_cap::cap_oversized_video_parts;

mod budget;
mod data_uri;
mod hydration;
#[cfg(test)]
mod test_support;
mod video_cap;
