//! Shared request/attempt vocabulary for compaction preparation: the input
//! bundle callers hand to `prepare`, the prepared request/attempt results,
//! and the empty-delta no-op predicates.

use crate::agent::llm::types::{CompactRequest, CompactionParentRequest};
use crate::agent::state::CompactionRecoveryPhase;
use crate::models::chat::Message;
use crate::repositories::CompactContextRecord;

/// Upper bound on unique split candidates tried per preflight. Resume-fit ordering
/// already prefers deep splits; this only caps pathological candidate lists.
/// Must stay high enough that deep resume-fit candidates are not truncated away
/// before a shallow checkpoint seed is considered.
pub(crate) const MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS: usize = 64;

/// After payload fit, zero new messages means the summarizer would only rewrite
/// an existing handoff. Callers must skip the compaction LLM and persist path.
pub(crate) fn should_noop_empty_compaction_delta(compacted_delta_count: usize) -> bool {
    compacted_delta_count == 0
}

/// Stable error code for empty-delta abort (telemetry + UI). Keep in sync with
/// frontend silent-dismiss handling in `compact-listener.ts`.
pub(crate) const EMPTY_DELTA_NOOP_ERROR: &str = "empty_delta_noop";

pub(crate) struct PreparedCompactionRequest {
    pub compact_event: CompactRequest,
    pub started_at_ms: i64,
    pub current_tail_id: Option<String>,
    pub compacted_delta_count: usize,
    pub reused_prior_summary: bool,
}

pub(crate) struct PreparedCompactionAttempt {
    pub prepared: PreparedCompactionRequest,
    pub recovery_phase: CompactionRecoveryPhase,
    pub retry_attempt: u32,
}

#[derive(Clone)]
pub(crate) struct PrepareCompactionRequestInput<'a> {
    pub session_id: &'a str,
    pub session_name: &'a str,
    pub messages: &'a [Message],
    pub split_idx: usize,
    pub measured_output_tokens_reserve: usize,
    pub parent_request: Option<CompactionParentRequest>,
    pub compact_context_record: Option<CompactContextRecord>,
    pub started_at_ms: i64,
    pub resume_completion_after_compact: bool,
    pub recovery_phase: CompactionRecoveryPhase,
    pub retry_attempt: u32,
}

#[cfg(test)]
mod tests {
    use super::should_noop_empty_compaction_delta;

    #[test]
    fn empty_delta_count_is_noop() {
        assert!(should_noop_empty_compaction_delta(0));
        assert!(!should_noop_empty_compaction_delta(1));
        assert!(!should_noop_empty_compaction_delta(12));
    }
}
