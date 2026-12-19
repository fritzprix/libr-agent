//! Overflow recovery ladder mechanics (#3299): the phase/retry escalation
//! step, the degraded-tools fit path, and the ladder driver that retries
//! `prepare_compaction_request` under escalating recovery phases.

use super::prepare::prepare_compaction_request;
use super::types::{PrepareCompactionRequestInput, PreparedCompactionAttempt};
use crate::agent::state::{AgentSession, CompactionRecoveryPhase};
use crate::mcp::types::MCPTool;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

const MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS: u32 = 3;

fn advance_compaction_overflow_recovery_step(
    recovery_phase: CompactionRecoveryPhase,
    retry_attempt: u32,
) -> Option<(CompactionRecoveryPhase, u32)> {
    match recovery_phase {
        CompactionRecoveryPhase::CacheAligned
            if retry_attempt < MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS =>
        {
            Some((CompactionRecoveryPhase::CacheAligned, retry_attempt + 1))
        }
        CompactionRecoveryPhase::CacheAligned => {
            Some((CompactionRecoveryPhase::OverflowRecovery, 0))
        }
        CompactionRecoveryPhase::OverflowRecovery => {
            Some((CompactionRecoveryPhase::DegradedTools, 0))
        }
        CompactionRecoveryPhase::DegradedTools => None,
    }
}

pub fn advance_compaction_overflow_recovery_step_for_testing(
    recovery_phase: CompactionRecoveryPhase,
    retry_attempt: u32,
) -> Option<(CompactionRecoveryPhase, u32)> {
    advance_compaction_overflow_recovery_step(recovery_phase, retry_attempt)
}

pub(super) fn should_abort_empty_delta_as_noop(
    recovery_phase: CompactionRecoveryPhase,
    retry_attempt: u32,
) -> bool {
    advance_compaction_overflow_recovery_step(recovery_phase, retry_attempt).is_none()
}

pub(super) fn degrade_tools_for_overflow_recovery(tools: &[MCPTool]) -> Vec<MCPTool> {
    tools
        .iter()
        .map(|tool| MCPTool {
            name: tool.name.clone(),
            title: tool.title.clone(),
            description: tool.description.clone(),
            // Overflow recovery is the last-resort fit path. We intentionally keep
            // only high-signal tool identity/description and drop verbose schemas so
            // the model still sees what tools exist while the payload stays small
            // enough to survive the degraded-tools phase.
            input_schema: crate::mcp::schema::MCPToolInputSchema::default(),
            output_schema: None,
            annotations: tool.annotations.clone(),
            libragent_wait: tool.libragent_wait.clone(),
        })
        .collect()
}

/// How far the recovery ladder may escalate past `CacheAligned` (#3299).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryLadderScope {
    /// Retry the `CacheAligned` budget only; exhausting it is a failure for
    /// this split, never an escalation into overflow recovery. The caller
    /// decides between a shallower split and the full-ladder pass.
    CacheAlignedOnly,
    /// The full ladder: `CacheAligned` -> `OverflowRecovery` -> `DegradedTools`.
    Full,
}

pub(crate) async fn prepare_compaction_request_with_recovery_ladder(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    input: PrepareCompactionRequestInput<'_>,
    initial_recovery_phase: CompactionRecoveryPhase,
    initial_retry_attempt: u32,
    scope: RecoveryLadderScope,
) -> Result<Option<PreparedCompactionAttempt>, String> {
    let mut recovery_phase = initial_recovery_phase;
    let mut retry_attempt = initial_retry_attempt;

    loop {
        match prepare_compaction_request(
            active_sessions,
            PrepareCompactionRequestInput {
                recovery_phase,
                retry_attempt,
                ..input.clone()
            },
        )
        .await
        {
            Ok(Some(prepared)) => {
                return Ok(Some(PreparedCompactionAttempt {
                    prepared,
                    recovery_phase,
                    retry_attempt,
                }));
            }
            Ok(None) => return Ok(None),
            Err(error) => {
                let Some((next_recovery_phase, next_retry_attempt)) =
                    advance_compaction_overflow_recovery_step(recovery_phase, retry_attempt)
                else {
                    return Err(error);
                };
                if scope == RecoveryLadderScope::CacheAlignedOnly
                    && next_recovery_phase != recovery_phase
                {
                    // The CacheAligned budget is spent for this split:
                    // overflowing here would drop the cached prefix. Escalation
                    // belongs to a shallower split or the full-ladder pass
                    // (#3299).
                    return Err(error);
                }
                log::warn!(
                    "🪜 Advancing local compaction overflow recovery before emit: session={}, from_phase={:?}, from_retry_attempt={}, to_phase={:?}, to_retry_attempt={}",
                    input.session_id,
                    recovery_phase,
                    retry_attempt,
                    next_recovery_phase,
                    next_retry_attempt
                );
                recovery_phase = next_recovery_phase;
                retry_attempt = next_retry_attempt;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::{active_with, init_settings_repository_for_test};
    use super::{
        prepare_compaction_request_with_recovery_ladder, should_abort_empty_delta_as_noop,
        PrepareCompactionRequestInput, RecoveryLadderScope, MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS,
    };
    use crate::agent::state::{build_test_session, AgentSession, CompactionRecoveryPhase};
    use crate::models::chat::Message;

    #[test]
    fn empty_delta_advances_ladder_until_degraded_tools_exhausted() {
        assert!(!should_abort_empty_delta_as_noop(
            CompactionRecoveryPhase::CacheAligned,
            0
        ));
        assert!(!should_abort_empty_delta_as_noop(
            CompactionRecoveryPhase::CacheAligned,
            MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS
        ));
        assert!(!should_abort_empty_delta_as_noop(
            CompactionRecoveryPhase::OverflowRecovery,
            0
        ));
        assert!(should_abort_empty_delta_as_noop(
            CompactionRecoveryPhase::DegradedTools,
            0
        ));
    }

    // #3299 gatekeeper round 1 (G1.2): production-path coverage for the
    // `RecoveryLadderScope` guard through the real `preparation` +
    // `payload.rs` budget fitting. The session budget (8192) is far below the
    // ~15k-token payload below, so every `CacheAligned` attempt fails and only
    // a lossy FIFO trim (`OverflowRecovery`) can fit: `CacheAlignedOnly` must
    // surface that failure instead of escalating, while `Full` must escalate
    // and fit.

    fn ladder_scope_test_session() -> AgentSession {
        let mut session = build_test_session("ladder-scope-session");
        session.max_input_context_override = Some(8192);
        session
    }

    fn ladder_scope_test_messages() -> Vec<Message> {
        let filler = "the quick brown fox jumps over the lazy dog while compaction fits payloads ";
        (0..20)
            .flat_map(|index| {
                let mut answer = Message::new_user_message(
                    "ladder-scope-session".to_string(),
                    format!("answer {index}: {}", filler.repeat(38)),
                    None,
                    None,
                );
                answer.role = "assistant".to_string();
                [
                    Message::new_user_message(
                        "ladder-scope-session".to_string(),
                        format!("request {index}"),
                        None,
                        None,
                    ),
                    answer,
                ]
            })
            .collect()
    }

    fn ladder_scope_input<'a>(messages: &'a [Message]) -> PrepareCompactionRequestInput<'a> {
        PrepareCompactionRequestInput {
            session_id: "ladder-scope-session",
            session_name: "ladder scope",
            messages,
            split_idx: messages.len(),
            measured_output_tokens_reserve: 0,
            parent_request: None,
            compact_context_record: None,
            started_at_ms: 0,
            resume_completion_after_compact: true,
            recovery_phase: CompactionRecoveryPhase::CacheAligned,
            retry_attempt: 0,
        }
    }

    #[tokio::test]
    async fn cache_aligned_only_scope_fails_instead_of_escalating() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        let active = active_with(ladder_scope_test_session());
        let messages = ladder_scope_test_messages();

        let result = prepare_compaction_request_with_recovery_ladder(
            &active,
            ladder_scope_input(&messages),
            CompactionRecoveryPhase::CacheAligned,
            0,
            RecoveryLadderScope::CacheAlignedOnly,
        )
        .await;

        match result {
            Ok(_) => panic!("CacheAlignedOnly must not produce a prepared attempt"),
            Err(error) => assert!(
                error.contains("advance to overflow recovery"),
                "unexpected prepare error: {error}"
            ),
        }
    }

    #[tokio::test]
    async fn full_scope_escalates_to_overflow_recovery_and_fits() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        let active = active_with(ladder_scope_test_session());
        let messages = ladder_scope_test_messages();
        // Full payload = every message + the compaction instruction overlay.
        let full_payload_len = messages.len() + 1;

        let result = prepare_compaction_request_with_recovery_ladder(
            &active,
            ladder_scope_input(&messages),
            CompactionRecoveryPhase::CacheAligned,
            0,
            RecoveryLadderScope::Full,
        )
        .await;

        let attempt = match result {
            Ok(Some(attempt)) => attempt,
            Ok(None) => panic!("prepare must not be a no-op for this payload"),
            Err(error) => {
                panic!("OverflowRecovery must fit the FIFO-trimmed payload: {error}")
            }
        };
        assert_eq!(
            attempt.recovery_phase,
            CompactionRecoveryPhase::OverflowRecovery
        );
        let prepared_len = attempt.prepared.compact_event.messages.len();
        assert!(
            prepared_len > 0 && prepared_len < full_payload_len,
            "prepared payload ({prepared_len}) must be trimmed below the full payload ({full_payload_len})"
        );
    }
}
