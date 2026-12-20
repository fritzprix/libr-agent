//! Persists raw compaction LLM output to workspace files for prompt tuning.
//!
//! Only clamped, output-cap-cut, failed-validation, or stream-aborted outputs
//! are written; logs carry paths and sizes, never the content.

use super::fallback::{
    build_compaction_raw_output_artifact, compaction_raw_output_relative_path,
    RawCompactionOutputDump,
};
use super::{CompactStreamMeta, CompactSummaryClampResult};
use crate::services::WorkspaceService;

/// Saves the pre-clamp LLM output so the compaction prompt can be tuned.
/// Logs only the path and sizes, never the content.
async fn dump_raw_compaction_output(dump: RawCompactionOutputDump<'_>) -> Option<String> {
    let relative_path = compaction_raw_output_relative_path(
        dump.session_id,
        dump.to_id,
        chrono::Utc::now().timestamp_millis(),
    );
    let text = build_compaction_raw_output_artifact(&dump);
    match WorkspaceService::workspace_write_file(
        &relative_path,
        text.as_bytes(),
        Some(dump.session_id.to_string()),
    )
    .await
    {
        Ok(()) => {
            log::warn!(
                "📝 Saved raw compaction output for session {} at '{}': raw_estimated_tokens={}, clamped_estimated_tokens={:?}, hard_limit_tokens={:?}",
                dump.session_id,
                relative_path,
                dump.raw_estimated_tokens,
                dump.clamped_estimated_tokens,
                dump.hard_limit_tokens
            );
            Some(relative_path)
        }
        Err(error) => {
            log::warn!(
                "Failed to persist raw compaction output '{}' for session {}: {}",
                relative_path,
                dump.session_id,
                error
            );
            None
        }
    }
}

/// Dumps the raw output when it was clamped or failed validation; a clean,
/// unclamped summary writes nothing.
#[allow(clippy::too_many_arguments)]
pub async fn dump_raw_compaction_output_if_needed(
    session_id: &str,
    to_id: &str,
    raw_output: &str,
    clamp: &CompactSummaryClampResult,
    validation: &Result<(), String>,
    retry_count: u32,
    model: &str,
    stream_meta: Option<&CompactStreamMeta>,
) -> Option<String> {
    let mut reasons = Vec::new();
    if stream_meta.is_some_and(CompactStreamMeta::hit_output_cap) {
        reasons.push("provider output cap reached (finish_reason=length)".to_string());
    }
    if clamp.was_clamped {
        reasons.push("clamped to hard limit".to_string());
    }
    if let Err(error) = validation {
        reasons.push(format!("validation failed: {error}"));
    }
    if reasons.is_empty() {
        return None;
    }
    let reason = reasons.join("; ");
    dump_raw_compaction_output(RawCompactionOutputDump {
        session_id,
        to_id,
        reason: &reason,
        raw_output,
        raw_estimated_tokens: clamp.original_estimated_tokens,
        clamped_estimated_tokens: Some(clamp.estimated_tokens),
        hard_limit_tokens: Some(clamp.hard_limit_tokens),
        retry_count,
        model,
        stream_meta,
    })
    .await
}

/// Dumps text received before a compaction stream failed or aborted; empty
/// partial output writes nothing.
pub async fn dump_partial_compaction_output_if_any(
    session_id: &str,
    to_id: &str,
    partial_output: &str,
    error_message: &str,
    retry_count: u32,
    model: &str,
) -> Option<String> {
    if partial_output.trim().is_empty() {
        return None;
    }
    dump_raw_compaction_output(RawCompactionOutputDump {
        session_id,
        to_id,
        reason: &format!("stream error or abort: {error_message}"),
        raw_output: partial_output,
        raw_estimated_tokens: crate::agent::llm::estimate_text_tokens(partial_output),
        clamped_estimated_tokens: None,
        hard_limit_tokens: None,
        retry_count,
        model,
        stream_meta: None,
    })
    .await
}
