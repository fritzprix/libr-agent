//! The compaction completion flow.
//!
//! `handle_compact_response` validates and stores a compact summary; when the
//! summary fails validation, `complete_compaction_with_hard_fallback` stores
//! the deterministic fallback artifact instead.

use super::context::compacted_messages_prefix_for_to_id;
use super::fallback::{
    build_compaction_hard_fallback_artifact, build_compaction_hard_fallback_summary,
    compaction_fallback_artifact_relative_path,
};
use super::md_export;
use super::persistence::{
    abort_empty_delta_compaction_and_resume, persist_compact_summary_and_resume,
    retry_invalid_compact_summary_if_possible, CompactSummaryPersistenceContext,
    CompactSummaryPersistenceData,
};
use super::raw_output_dump::dump_raw_compaction_output_if_needed;
use super::summary;
use super::summary::validate_compact_summary;
use super::types::OUTPUT_CAP_SUMMARY_ERROR;
use super::types::{CompactResponseOutcome, CompactResponseParams, CompactStreamMeta};
use crate::services::WorkspaceService;

pub(super) async fn complete_compaction_with_hard_fallback(
    context: CompactSummaryPersistenceContext<'_>,
    failure_reason: &str,
    snapshot: Option<&crate::agent::state::CompactionSnapshot>,
) -> Result<CompactResponseOutcome, String> {
    let compacted_messages = compacted_messages_prefix_for_to_id(
        context.data.active_sessions,
        context.data.session_id,
        &context.data.to_id,
    )
    .await;
    let created_at = chrono::Utc::now().timestamp_millis();
    let artifact_relative_path = compaction_fallback_artifact_relative_path(
        context.data.session_id,
        &context.data.to_id,
        created_at,
    );
    let artifact_text = build_compaction_hard_fallback_artifact(
        context.data.session_id,
        &context.data.to_id,
        context.data.compacted_delta_count,
        &compacted_messages,
        &artifact_relative_path,
        snapshot,
        failure_reason,
    );
    let artifact_write_result = WorkspaceService::workspace_write_file(
        &artifact_relative_path,
        artifact_text.as_bytes(),
        Some(context.data.session_id.to_string()),
    )
    .await;
    let saved_artifact_relative_path = match artifact_write_result {
        Ok(()) => Some(artifact_relative_path.as_str()),
        Err(error) => {
            log::warn!(
                "Failed to persist compaction fallback artifact '{}' for session {}: {}",
                artifact_relative_path,
                context.data.session_id,
                error
            );
            None
        }
    };

    // ✅ NEW: Write pre-compaction markdown for AI context recovery in fallback path
    let markdown_result = md_export::write_compaction_markdown(
        context.data.session_id,
        &compacted_messages,
        3, // max_epochs
    )
    .await;

    let mut summary = build_compaction_hard_fallback_summary(
        &compacted_messages,
        saved_artifact_relative_path,
        &context.data.to_id,
        context.data.compacted_delta_count,
        snapshot,
        failure_reason,
    );
    let planning_seeds =
        crate::agent::llm::completion::load_compaction_planning_seeds(context.data.session_id)
            .await;
    summary = crate::agent::llm::completion::ensure_must_and_intent_sections(
        &summary,
        &compacted_messages,
        &planning_seeds,
    );

    if let Ok((relative_path, _)) = &markdown_result {
        summary.push_str(&md_export::format_transcript_recovery_suffix(relative_path));
    } else if let Err(e) = &markdown_result {
        log::warn!(
            "Failed to write pre_compaction markdown in fallback path: {}",
            e
        );
    }
    if saved_artifact_relative_path.is_some() {
        log::warn!(
            "🧯 Stored deterministic compaction fallback for session {} at '{}' after failure: {}",
            context.data.session_id,
            artifact_relative_path,
            failure_reason
        );
    } else {
        log::warn!(
            "🧯 Stored deterministic compaction fallback summary without artifact for session {} after failure: {}",
            context.data.session_id,
            failure_reason
        );
    }
    let epoch_path = markdown_result
        .as_ref()
        .ok()
        .map(|(relative_path, _)| relative_path.clone());
    let mut context = context;
    context.data.telemetry_phase =
        crate::agent::compaction_telemetry::CompactionTelemetryPhase::HardFallback;
    context.data.epoch_path = epoch_path;
    context.data.fallback_path = saved_artifact_relative_path.map(|path| path.to_string());
    persist_compact_summary_and_resume(context, summary).await
}

pub async fn handle_compact_response(
    params: CompactResponseParams<'_>,
) -> Result<CompactResponseOutcome, String> {
    let CompactResponseParams {
        active_sessions,
        event_dispatcher,
        session_repo,
        proxy_manager,
        session_id,
        to_id,
        compacted_delta_count,
        summary,
        stream_meta,
    } = params;
    let (compaction, session_name) = {
        let active = active_sessions.read().await;
        active.get(session_id).map_or((None, None), |session| {
            (
                Some(session.compaction.clone()),
                session.metadata.name.clone(),
            )
        })
    };
    let started_at_ms = if let Some(compaction) = &compaction {
        compaction.snapshot().await.started_at_ms()
    } else {
        None
    };
    if let Some(compaction) = &compaction {
        let Some(current_request) = compaction.current_request().await else {
            log::warn!(
                "Ignoring stale compaction response for session {}: no active request for to_id={}",
                session_id,
                to_id
            );
            return Ok(CompactResponseOutcome { retried: false });
        };
        if current_request.to_id != to_id {
            log::warn!(
                "Ignoring stale compaction response for session {}: response_to_id={}, active_to_id={}",
                session_id,
                to_id,
                current_request.to_id
            );
            return Ok(CompactResponseOutcome { retried: false });
        }
    } else {
        log::warn!(
            "Ignoring stale compaction response for session {}: no active compaction controller for to_id={}",
            session_id,
            to_id
        );
        return Ok(CompactResponseOutcome { retried: false });
    }

    // Defense in depth: prepare should already no-op empty deltas, but if a
    // response still arrives with compacted_delta_count==0, never rewrite handoff.
    if crate::agent::llm::completion::compaction::should_noop_empty_compaction_delta(
        compacted_delta_count,
    ) {
        return abort_empty_delta_compaction_and_resume(CompactSummaryPersistenceContext {
            data: CompactSummaryPersistenceData {
                active_sessions,
                session_id,
                session_name,
                to_id,
                compacted_delta_count,
                telemetry_phase:
                    crate::agent::compaction_telemetry::CompactionTelemetryPhase::Failed,
                epoch_path: None,
                fallback_path: None,
                raw_output_path: None,
            },
            event_dispatcher,
            session_repo,
            proxy_manager,
        })
        .await;
    }

    let context_settings =
        crate::agent::llm::completion::load_context_management_settings_for_session(
            active_sessions,
            session_id,
        )
        .await;
    let compacted_messages =
        compacted_messages_prefix_for_to_id(active_sessions, session_id, &to_id).await;
    let clamped_summary = summary::clamp_compact_summary_to_context_limit(
        session_id,
        &summary,
        &compacted_messages,
        context_settings.max_input_context(),
    );
    if clamped_summary.was_clamped {
        log::warn!(
            "✂️ Clamped oversized compact summary in backend: session={}, hard_limit_tokens={}, original_estimated_tokens={}, clamped_estimated_tokens={}",
            session_id,
            clamped_summary.hard_limit_tokens,
            clamped_summary.original_estimated_tokens,
            clamped_summary.estimated_tokens
        );
    }
    // A summary the provider cut at its output cap can pass text validation
    // while missing its tail; never store it. The error text also marks the
    // retry ladder to skip the same request (#3375).
    let validation_result = if stream_meta
        .as_ref()
        .is_some_and(CompactStreamMeta::hit_output_cap)
    {
        Err(OUTPUT_CAP_SUMMARY_ERROR.to_string())
    } else {
        validate_compact_summary(&clamped_summary.summary, compacted_delta_count)
    };
    let retry_count = match &compaction {
        Some(compaction) => compaction.summary_retry_count().await,
        None => 0,
    };
    let model = {
        let active = active_sessions.read().await;
        active
            .get(session_id)
            .map(|session| session.metadata.model.clone())
            .unwrap_or_else(|| "unknown".to_string())
    };
    let raw_output_path = dump_raw_compaction_output_if_needed(
        session_id,
        &to_id,
        &summary,
        &clamped_summary,
        &validation_result,
        retry_count,
        &model,
        stream_meta.as_ref(),
    )
    .await;
    if let Err(validation_error) = validation_result {
        if let Some(outcome) = retry_invalid_compact_summary_if_possible(
            active_sessions,
            session_id,
            &validation_error,
        )
        .await?
        {
            return Ok(outcome);
        }
        let fallback_snapshot = if let Some(compaction) = &compaction {
            Some(compaction.snapshot().await)
        } else {
            None
        };
        return complete_compaction_with_hard_fallback(
            CompactSummaryPersistenceContext {
                data: CompactSummaryPersistenceData {
                    active_sessions,
                    session_id,
                    session_name,
                    to_id,
                    compacted_delta_count,
                    telemetry_phase:
                        crate::agent::compaction_telemetry::CompactionTelemetryPhase::HardFallback,
                    epoch_path: None,
                    fallback_path: None,
                    raw_output_path,
                },
                event_dispatcher,
                session_repo,
                proxy_manager,
            },
            &validation_error,
            fallback_snapshot.as_ref(),
        )
        .await;
    }

    log::info!(
        "✅ Compact response stored for session {}: to_id={}, compacted_delta_count={}, summary_chars={}, summary_est_tokens={}, stream_usage={}, elapsed_ms={}",
        session_id,
        to_id,
        compacted_delta_count,
        clamped_summary.summary.len(),
        clamped_summary.estimated_tokens,
        stream_meta
            .as_ref()
            .map_or_else(|| "unknown".to_string(), CompactStreamMeta::describe_usage),
        started_at_ms
            .map(|value| (chrono::Utc::now().timestamp_millis() - value).to_string())
            .unwrap_or_else(|| "unknown".to_string())
    );

    // ✅ NEW: Write pre-compaction markdown for AI context recovery
    let markdown_result = md_export::write_compaction_markdown(
        session_id,
        &compacted_messages,
        3, // max_epochs
    )
    .await;

    let planning_seeds =
        crate::agent::llm::completion::load_compaction_planning_seeds(session_id).await;
    let mut final_summary = crate::agent::llm::completion::ensure_must_and_intent_sections(
        &clamped_summary.summary,
        &compacted_messages,
        &planning_seeds,
    );
    if let Ok((relative_path, _)) = &markdown_result {
        final_summary.push_str(&md_export::format_transcript_recovery_suffix(relative_path));
    } else if let Err(e) = &markdown_result {
        log::warn!("Failed to write pre_compaction markdown: {}", e);
    }

    let epoch_path = markdown_result
        .as_ref()
        .ok()
        .map(|(relative_path, _)| relative_path.clone());
    persist_compact_summary_and_resume(
        CompactSummaryPersistenceContext {
            data: CompactSummaryPersistenceData {
                active_sessions,
                session_id,
                session_name,
                to_id,
                compacted_delta_count,
                telemetry_phase:
                    crate::agent::compaction_telemetry::CompactionTelemetryPhase::Succeeded,
                epoch_path,
                fallback_path: None,
                raw_output_path,
            },
            event_dispatcher,
            session_repo,
            proxy_manager,
        },
        final_summary,
    )
    .await
}
