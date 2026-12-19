//! Compaction subsystem facade.
//!
//! Re-exports the compact workflow surface (`handle_compact_response`, raw
//! output dumps, context persistence helpers) so `session_manager` and the
//! command layer keep stable import paths. Implementations live in the child
//! modules; nothing else is defined here.

mod compaction_flow;
mod context;
mod fallback;
mod manager;
mod md_export;
mod persistence;
mod raw_output_dump;
mod recovery;
mod summary;
mod types;

// Private re-exports so sibling modules keep resolving these via `super::`.
use self::compaction_flow::complete_compaction_with_hard_fallback;
use self::types::OUTPUT_CAP_SUMMARY_ERROR;

pub use self::compaction_flow::handle_compact_response;
pub use self::context::{get_compact_context, CompactContextView};
pub use self::fallback::{
    build_compaction_hard_fallback_summary_for_testing,
    compaction_fallback_artifact_relative_path_for_testing,
};
pub use self::persistence::clear_message_prompt_token_checkpoint_for_testing;
pub use self::raw_output_dump::{
    dump_partial_compaction_output_if_any, dump_raw_compaction_output_if_needed,
};
pub use self::recovery::{
    handle_compact_error_with_dispatcher, should_retry_budget_related_blocking_compaction,
};
pub use self::summary::{
    clamp_compact_summary_to_context_limit, validate_compact_summary_for_testing,
    CompactSummaryClampResult,
};
pub use self::types::{CompactResponseOutcome, CompactResponseParams, CompactStreamMeta};
