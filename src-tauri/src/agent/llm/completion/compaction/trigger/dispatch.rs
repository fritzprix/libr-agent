//! Compaction dispatch, telemetry, and trigger logging for the preflight
//! compaction trigger (#3318, extracted from the monolithic `trigger.rs`):
//! claims the slot via `try_begin`, emits the start events with rollback on
//! failure, handles in-flight reuse, and owns the shared Started-telemetry
//! builder plus the single trigger log.

use crate::agent::compaction_telemetry::{CompactionTelemetryEventDraft, CompactionTelemetryPhase};
use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::completion::compaction::preparation::PreparedCompactionAttempt;
use crate::agent::state::{
    CompactionBeginOutcome, CompactionKind, CompactionReuseOutcome, CompactionRuntimeState,
};

/// Outcome of [`begin_and_emit_compaction`].
pub(super) enum CompactionDispatchOutcome {
    /// A new compaction was claimed and started; the caller still emits the
    /// trigger log.
    Started,
    /// An already in-flight compaction was reused; the reuse path logged its
    /// own message and the caller returns success.
    ReusedInFlight,
}

/// Shared `Started` telemetry draft (#3318): the fresh-start and the in-flight
/// reuse paths pushed the same shape.
fn started_telemetry_draft(to_id: String, condensed_count: usize) -> CompactionTelemetryEventDraft {
    CompactionTelemetryEventDraft {
        phase: CompactionTelemetryPhase::Started,
        to_id: Some(to_id),
        condensed_count: Some(condensed_count),
        error: None,
        epoch_path: None,
        fallback_path: None,
        raw_output_path: None,
        prompt_tokens_before: None,
        prompt_tokens_after_projection: None,
    }
}

/// Claims the compaction slot and emits the compaction-start events.
///
/// `Started`: recovery progress and the current request were recorded,
/// `compact_started` was emitted, and the compact request was handed to the
/// manager sink; emit/dispatch failures roll the runtime state back.
/// `ReusedInFlight`: an in-flight compaction was reused (optionally arming
/// resume-after-compact) and already logged.
pub(super) async fn begin_and_emit_compaction(
    compaction: &CompactionRuntimeState,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    session_name: &str,
    resume_completion_after_compact: bool,
    attempt: &PreparedCompactionAttempt,
) -> Result<CompactionDispatchOutcome, String> {
    let compact_event = attempt.prepared.compact_event.clone();
    let kind = if resume_completion_after_compact {
        CompactionKind::Preflight
    } else {
        CompactionKind::Manual
    };
    match compaction
        .try_begin(
            kind,
            attempt.prepared.current_tail_id.clone(),
            attempt.prepared.started_at_ms,
        )
        .await
    {
        CompactionBeginOutcome::Started => {
            compaction
                .set_recovery_progress(attempt.recovery_phase, attempt.retry_attempt)
                .await;
            compaction.set_current_request(compact_event.clone()).await;
            if let Err(error) = dispatcher.emit_compact_started(
                session_id.to_string(),
                Some(session_name.to_string()),
                resume_completion_after_compact,
            ) {
                compaction.clear_runtime_state(true).await;
                compaction.reset_recovery_progress().await;
                return Err(error);
            }
            compaction
                .push_telemetry_event(started_telemetry_draft(
                    compact_event.to_id.clone(),
                    compact_event.compacted_delta_count,
                ))
                .await;
            if let Err(error) = crate::agent::llm::rust_executor::dispatch_compaction(
                &compact_event,
                crate::agent::llm::rust_executor::channel_manager_sink,
            )
            .await
            .map_err(|e| e.display_message)
            {
                compaction.clear_runtime_state(true).await;
                compaction.reset_recovery_progress().await;
                return Err(error);
            }
        }
        CompactionBeginOutcome::AlreadyInFlight => {
            let reuse_outcome = if resume_completion_after_compact {
                compaction.arm_resume_completion().await
            } else {
                CompactionReuseOutcome::NoChange
            };
            dispatcher.emit_compact_started(
                session_id.to_string(),
                Some(session_name.to_string()),
                resume_completion_after_compact,
            )?;
            if let Some(current_request) = compaction.current_request().await {
                compaction
                    .push_telemetry_event(started_telemetry_draft(
                        current_request.to_id,
                        current_request.compacted_delta_count,
                    ))
                    .await;
            }
            if resume_completion_after_compact {
                match reuse_outcome {
                    CompactionReuseOutcome::Promoted | CompactionReuseOutcome::NoChange => {
                        log::info!(
                            "⏳ Reusing in-flight compaction and arming resume-after-compact: session={}, mode=preflight",
                            session_id
                        );
                    }
                    CompactionReuseOutcome::NotInFlight => {
                        return Err(format!(
                            "Compaction phase unexpectedly became idle while reusing preflight compaction for session {}",
                            session_id
                        ));
                    }
                }
            } else {
                log::info!(
                    "⏳ Reusing in-flight compaction without resume-after-compact: session={}, mode=manual",
                    session_id
                );
            }
            return Ok(CompactionDispatchOutcome::ReusedInFlight);
        }
    }
    Ok(CompactionDispatchOutcome::Started)
}

/// Arguments for the shared post-dispatch trigger log (#3318).
pub(super) struct TriggeredLogArgs<'a> {
    pub session_id: &'a str,
    pub resume_completion_after_compact: bool,
    pub to_id: &'a str,
    pub checkpoint_seed_split_idx: usize,
    pub chosen_split_idx: usize,
    pub compacted_delta_count: usize,
    pub reused_prior_summary: bool,
    pub projected_resume_tokens: usize,
    pub effective_input_budget: usize,
    pub tail: Option<&'a str>,
    pub started_at_ms: i64,
}

/// The single trigger log for both kinds: the duplicated preflight and manual
/// blocks differed only in icon and wording (#3318); their placeholder lists
/// and arguments were identical.
pub(super) fn log_compaction_triggered(args: TriggeredLogArgs<'_>) {
    let (icon, label) = if args.resume_completion_after_compact {
        ("⏸️", "Preflight compaction triggered")
    } else {
        ("🧰", "Manual compaction triggered")
    };
    log::info!(
        "{icon} {label}: session={}, to_id={}, checkpoint_seed_split_idx={}, chosen_split_idx={}, compacted_delta_count={}, reused_prior_summary={}, projected_resume_tokens={}, effective_input_budget={}, tail={}, started_at_ms={}",
        args.session_id,
        args.to_id,
        args.checkpoint_seed_split_idx,
        args.chosen_split_idx,
        args.compacted_delta_count,
        args.reused_prior_summary,
        args.projected_resume_tokens,
        args.effective_input_budget,
        args.tail.unwrap_or("?"),
        args.started_at_ms
    );
}
