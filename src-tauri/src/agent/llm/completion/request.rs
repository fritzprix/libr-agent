mod compact;
mod context_selection;
mod formatting;
mod orchestration;

pub use compact::{
    apply_compact_summary_projection, build_compact_summary_message,
    build_compact_summary_message_for_messages, build_compact_summary_text,
    summarize_recent_tool_calls,
};
pub use context_selection::resolve_preserved_calibration_ratio;
pub use formatting::{merge_consecutive_user_messages, normalize_request_messages};
// Crate-internal: manual/preflight compaction loads share this normalization
// with the live completion path (#3300).
pub(crate) use formatting::resolve_message_references;
pub use orchestration::request_llm_completion;
