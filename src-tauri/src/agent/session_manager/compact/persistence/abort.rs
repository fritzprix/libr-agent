//! Empty-delta defense: abort an in-flight compaction without rewriting
//! compact context, emit Failed, then resume (issue #3669 split of
//! `persistence.rs`).

use super::super::CompactResponseOutcome;
use super::runtime::spawn_resume_completion;
use super::CompactSummaryPersistenceContext;
use crate::agent::compaction_telemetry::{CompactionTelemetryEventDraft, CompactionTelemetryPhase};
use crate::agent::llm::types::CompactStatePhase;
use crate::agent::state::CompactionResumeAction;
use std::sync::Arc;

pub(in super::super) async fn abort_empty_delta_compaction_and_resume(
    context: CompactSummaryPersistenceContext<'_>,
) -> Result<CompactResponseOutcome, String> {
    let CompactSummaryPersistenceContext {
        data,
        event_dispatcher,
        session_repo,
        proxy_manager,
    } = context;
    let active_sessions = data.active_sessions;
    let session_id = data.session_id;
    let to_id = data.to_id;
    let session_name = data.session_name;
    let compacted_delta_count = data.compacted_delta_count;

    log::warn!(
        "⏭️ Aborting empty-delta compaction without persist: session={}, to_id={}, compacted_delta_count={}",
        session_id,
        to_id,
        compacted_delta_count
    );

    let resume_action = {
        let compaction = {
            let active = active_sessions.read().await;
            active
                .get(session_id)
                .map(|session| session.compaction.clone())
        };
        if let Some(compaction) = compaction {
            compaction
                .push_telemetry_event(CompactionTelemetryEventDraft {
                    phase: CompactionTelemetryPhase::Failed,
                    to_id: Some(to_id.clone()),
                    condensed_count: Some(0),
                    error: Some(
                        crate::agent::llm::completion::compaction::EMPTY_DELTA_NOOP_ERROR
                            .to_string(),
                    ),
                    epoch_path: None,
                    fallback_path: None,
                    raw_output_path: None,
                    prompt_tokens_before: None,
                    prompt_tokens_after_projection: None,
                })
                .await;
            // complete_success clears request + returns ResumeCompletion for preflight
            // without treating this as a persisted handoff rewrite.
            Some(compaction.complete_success().await)
        } else {
            None
        }
    };
    let resume_action = resume_action.unwrap_or(CompactionResumeAction::Nothing);

    // Still emit Failed so UI clears compacting/awaiting flags; frontend silences
    // the toast for EMPTY_DELTA_NOOP_ERROR (intentional skip, not a user error).
    let dispatcher = event_dispatcher.as_ref();
    if let Err(error) = dispatcher.emit_compact_finished(
        session_id.to_string(),
        session_name,
        CompactStatePhase::Failed,
        Some(crate::agent::llm::completion::compaction::EMPTY_DELTA_NOOP_ERROR.to_string()),
    ) {
        log::warn!(
            "Failed to emit compact finished state for session {} after empty-delta abort: {}",
            session_id,
            error
        );
    }

    let resume_repo = session_repo.clone();
    let resume_active_sessions = active_sessions.clone();
    let resume_proxy_manager = proxy_manager.clone();
    let resume_session_id = session_id.to_string();
    let dispatcher_arc = Arc::clone(event_dispatcher);
    crate::agent::workflow::continue_pending_after_compaction(
        session_repo,
        active_sessions,
        proxy_manager,
        &dispatcher_arc,
        session_id,
        resume_action,
        || {
            spawn_resume_completion(
                &resume_repo,
                &resume_active_sessions,
                &resume_proxy_manager,
                &dispatcher_arc,
                &resume_session_id,
                "LLM completion after empty-delta compaction abort",
            );
        },
    )
    .await?;

    Ok(CompactResponseOutcome { retried: false })
}
