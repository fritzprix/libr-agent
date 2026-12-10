//! Two-pass split-candidate search for the preflight compaction trigger
//! (#3318, extracted from the monolithic `trigger.rs`).

use crate::agent::llm::completion::compaction::preparation::{
    PreparedCompactionAttempt, RecoveryLadderScope, MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS,
};
use crate::agent::state::CompactionRecoveryPhase;
use std::future::Future;

/// Search resume-fit split candidates with the two-pass recovery ordering
/// (#3299):
///
/// 1. Pass 1 tries every candidate deep → shallow with only the
///    `CacheAligned` ladder, preserving the provider prompt/KV cache prefix.
/// 2. Pass 2 runs only if pass 1 produced no prepared attempt, re-running the
///    same candidate sequence with the full recovery ladder.
///
/// If any candidate can be prepared under `CacheAligned`, the full ladder
/// never runs. Candidates whose projected post-compact resume still exceeds
/// `effective_input_budget` are skipped in both passes.
///
/// A session whose `initial_recovery_phase` already escalated past
/// `CacheAligned` (provider-side retries) skips pass 1: resetting it to
/// `CacheAligned` would discard the escalation, so a single full-ladder pass
/// runs from the persisted phase instead.
pub(super) async fn search_split_candidates<F, Fut>(
    session_id: &str,
    candidates: &[usize],
    effective_input_budget: usize,
    initial_recovery_phase: CompactionRecoveryPhase,
    projected_resume_tokens: impl Fn(usize) -> usize,
    mut prepare: F,
) -> Option<(usize, PreparedCompactionAttempt)>
where
    F: FnMut(usize, RecoveryLadderScope) -> Fut,
    Fut: Future<Output = Result<Option<PreparedCompactionAttempt>, String>>,
{
    let candidates: Vec<usize> = candidates
        .iter()
        .copied()
        .take(MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS)
        .collect();

    let pass_scopes: Vec<RecoveryLadderScope> = if initial_recovery_phase
        == CompactionRecoveryPhase::CacheAligned
    {
        vec![
            RecoveryLadderScope::CacheAlignedOnly,
            RecoveryLadderScope::Full,
        ]
    } else {
        log::warn!(
                "🪜 Session recovery phase already escalated past CacheAligned; running a single full ladder pass (#3299): session={}, initial_recovery_phase={:?}",
                session_id,
                initial_recovery_phase
            );
        vec![RecoveryLadderScope::Full]
    };

    for (pass_number, scope) in pass_scopes.into_iter().enumerate() {
        if scope == RecoveryLadderScope::Full && pass_number > 0 {
            log::warn!(
                "🪜 Full recovery ladder pass started (#3299): session={} — no resume-fit candidate could be prepared under CacheAligned alone",
                session_id
            );
        }
        for &split_idx in &candidates {
            let projected_resume = projected_resume_tokens(split_idx);
            if projected_resume >= effective_input_budget {
                log::info!(
                    "⏭️ Skipping split that cannot fit post-compact resume: session={}, split_idx={}, projected_resume_tokens={}, effective_input_budget={}",
                    session_id,
                    split_idx,
                    projected_resume,
                    effective_input_budget
                );
                continue;
            }

            match prepare(split_idx, scope).await {
                Ok(Some(attempt)) => return Some((split_idx, attempt)),
                Ok(None) => {
                    log::info!(
                        "⏭️ Preflight compaction prepare returned no-op for split: session={}, split_idx={}, scope={:?}",
                        session_id,
                        split_idx,
                        scope
                    );
                }
                Err(error) => {
                    // Compaction-input fitting failed for this resume-fit split;
                    // try the next shallower ownership-safe candidate instead of
                    // aborting preflight.
                    log::warn!(
                        "⚠️ Preflight compaction prepare failed for split, trying next candidate: session={}, split_idx={}, scope={:?}, error={}",
                        session_id,
                        split_idx,
                        scope,
                        error
                    );
                }
            }
        }
    }

    None
}

/// Puts the resume-fit preferred split first while keeping the deep-to-shallow
/// candidate order (#3318, extracted from the trigger orchestration).
pub(super) fn order_split_candidates(
    split_candidates: &mut Vec<usize>,
    preferred_split_idx: usize,
) {
    // Ensure the resume-fit preferred split is tried first among deep→shallow order.
    if let Some(pos) = split_candidates
        .iter()
        .position(|&idx| idx == preferred_split_idx)
    {
        let preferred = split_candidates.remove(pos);
        split_candidates.insert(0, preferred);
    } else {
        split_candidates.insert(0, preferred_split_idx);
    }
}
