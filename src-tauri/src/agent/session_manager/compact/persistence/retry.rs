//! One-shot retry ladder for content-invalid compaction summaries (#3379,
//! issue #3669 split of `persistence.rs`).

use super::super::{CompactResponseOutcome, OUTPUT_CAP_SUMMARY_ERROR};
use crate::agent::state::AgentSession;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// One content-invalid summary is re-sent at most once, then the hard
/// fallback takes over (#3379).
const MAX_COMPACTION_SUMMARY_RETRY_ATTEMPTS: u32 = 1;

pub(in super::super) async fn retry_invalid_compact_summary_if_possible(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    validation_error: &str,
) -> Result<Option<CompactResponseOutcome>, String> {
    // Re-sending the same request would be cut at the output cap again: a
    // deterministic repeat, so the ladder is skipped and the caller runs the
    // hard fallback instead (#3375).
    if validation_error == OUTPUT_CAP_SUMMARY_ERROR {
        log::warn!(
            "Skipping compaction summary retry: the provider cut the summary at the output cap; session={}",
            session_id
        );
        return Ok(None);
    }
    let compaction = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .map(|session| session.compaction.clone())
    };
    let Some(compaction) = compaction else {
        return Ok(None);
    };

    let snapshot = compaction.snapshot().await;
    if !snapshot.blocks_workflow() {
        return Ok(None);
    }

    let Some(compact_event) = compaction.current_request().await else {
        return Ok(None);
    };

    let current_retry_count = compaction.summary_retry_count().await;
    if current_retry_count >= MAX_COMPACTION_SUMMARY_RETRY_ATTEMPTS {
        return Ok(None);
    }

    let retry_count = compaction.increment_summary_retry_count().await;
    log::warn!(
        "🔁 Retrying compaction summary request after validation failure: session={}, retry_count={}, error={}",
        session_id,
        retry_count,
        validation_error
    );
    crate::agent::llm::rust_executor::dispatch_compaction(
        &compact_event,
        crate::agent::llm::rust_executor::channel_manager_sink,
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(Some(CompactResponseOutcome { retried: true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::context::registry::ContextRegistry;
    use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
    use crate::agent::llm::types::CompactRequest;
    use crate::agent::state::CompactionKind;

    /// Builds an in-flight compaction with a stored request for
    /// `retry_invalid_compact_summary_if_possible`. The stored request has no
    /// parent, so a re-dispatch fails fast without network
    /// (`RUST_EXECUTOR_NO_COMPACTION_PARENT`): the retry counter, incremented
    /// before the re-dispatch, is the observable proof a retry was made
    /// (#3379 acceptance).
    async fn in_flight_compaction_with_stored_request(
        sid: &str,
        kind: CompactionKind,
    ) -> Arc<RwLock<HashMap<String, AgentSession>>> {
        let session = crate::repositories::SessionMetadata::test_fixture(sid);
        let agent_session = AgentSession::new(session, Arc::new(ContextRegistry::new()), None);
        agent_session
            .compaction
            .try_begin(kind, Some(format!("tail-{sid}")), 1_000)
            .await;
        agent_session
            .compaction
            .set_current_request(CompactRequest {
                session_id: sid.to_string(),
                session_name: "compact-test".to_string(),
                messages: Vec::new(),
                to_id: format!("boundary-{sid}"),
                compacted_delta_count: 1,
                parent_request: None,
                resume_completion_after_compact: true,
            })
            .await;
        Arc::new(RwLock::new(HashMap::from([(
            sid.to_string(),
            agent_session,
        )])))
    }

    async fn summary_retry_count_of(
        active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
        sid: &str,
    ) -> u32 {
        active_sessions
            .read()
            .await
            .get(sid)
            .expect("session should exist")
            .compaction
            .summary_retry_count()
            .await
    }

    /// #3379: a content-invalid summary is re-sent at most one time. The
    /// first invalid summary consumes the single retry; the second one finds
    /// the ladder exhausted, so the caller runs the hard fallback instead.
    #[tokio::test]
    async fn content_invalid_summary_retries_once_then_ladder_is_exhausted() {
        let _lock = crate::state::lock_test_global_state().await;
        let _env = init_isolated_test_env().await;
        let sid = "compact-retry-once-3379";
        let active_sessions =
            in_flight_compaction_with_stored_request(sid, CompactionKind::Preflight).await;

        // First invalid summary: exactly one re-send is allowed. The
        // parentless re-dispatch fails without a provider, and the counter —
        // incremented before the re-dispatch — proves the retry happened.
        let first = retry_invalid_compact_summary_if_possible(
            &active_sessions,
            sid,
            "Compaction summary was too short: got 4 chars, expected at least 32.",
        )
        .await;
        let first_error = first.expect_err("the parentless re-dispatch must surface its error");
        assert!(
            first_error.contains("no parent request"),
            "the retry must fail inside the re-dispatch, got: {first_error}"
        );
        assert_eq!(
            summary_retry_count_of(&active_sessions, sid).await,
            1,
            "the first invalid summary must trigger exactly one retry"
        );

        // Second invalid summary: the ladder is exhausted, so the caller gets
        // `Ok(None)` and runs the hard fallback.
        let second = retry_invalid_compact_summary_if_possible(
            &active_sessions,
            sid,
            "Compaction summary was empty.",
        )
        .await;
        assert!(
            matches!(second, Ok(None)),
            "an exhausted ladder must not retry again, got {second:?}"
        );
        assert_eq!(
            summary_retry_count_of(&active_sessions, sid).await,
            1,
            "no further retry may be counted past the limit"
        );
    }

    /// #3379 regression: a manual compaction never blocks the workflow, so an
    /// invalid summary is not re-sent and the counter stays at 0.
    #[tokio::test]
    async fn manual_compaction_never_retries_invalid_summary() {
        let _lock = crate::state::lock_test_global_state().await;
        let _env = init_isolated_test_env().await;
        let sid = "compact-retry-manual-3379";
        let active_sessions =
            in_flight_compaction_with_stored_request(sid, CompactionKind::Manual).await;

        let outcome = retry_invalid_compact_summary_if_possible(
            &active_sessions,
            sid,
            "Compaction summary contained tool-call markup or execution payload.",
        )
        .await
        .expect("a manual compaction must not attempt a re-dispatch");
        assert!(outcome.is_none(), "a manual compaction must not retry");
        assert_eq!(
            summary_retry_count_of(&active_sessions, sid).await,
            0,
            "the counter must stay untouched for a manual compaction"
        );
    }
}
