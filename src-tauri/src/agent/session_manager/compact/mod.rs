mod context;
mod fallback;
mod md_export;
mod persistence;
mod recovery;
mod summary;

use self::context::compacted_messages_prefix_for_to_id;
use self::fallback::{
    build_compaction_hard_fallback_artifact, build_compaction_hard_fallback_summary,
    build_compaction_raw_output_artifact, compaction_fallback_artifact_relative_path,
    compaction_raw_output_relative_path, RawCompactionOutputDump,
};
use self::persistence::{
    abort_empty_delta_compaction_and_resume, persist_compact_summary_and_resume,
    retry_invalid_compact_summary_if_possible, CompactSummaryPersistenceContext,
    CompactSummaryPersistenceData,
};
use self::summary::validate_compact_summary;
use super::AgentSessionManager;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::CompactContextRecord;
use crate::repositories::SessionRepository;
use crate::services::WorkspaceService;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

pub use self::context::{
    get_compact_context, get_compact_context_view, save_compact_context,
    wait_for_compaction_to_settle, CompactContextView,
};
pub use self::fallback::{
    build_compaction_hard_fallback_summary_for_testing,
    compaction_fallback_artifact_relative_path_for_testing,
};
pub use self::persistence::clear_message_prompt_token_checkpoint_for_testing;
pub use self::recovery::{
    handle_compact_error_with_dispatcher, should_retry_budget_related_blocking_compaction,
};
pub use self::summary::{
    clamp_compact_summary_to_context_limit, validate_compact_summary_for_testing,
    CompactSummaryClampResult,
};

/// What the frontend stream exposed about the compaction call; every field is
/// absent for providers that do not report it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactStreamMeta {
    pub finish_reason: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    /// Prompt tokens the provider served from its prompt cache (#3298), so
    /// compaction cache hits are observable in the completion log.
    pub cached_prompt_tokens: Option<u64>,
}

impl CompactStreamMeta {
    fn hit_output_cap(&self) -> bool {
        matches!(self.finish_reason.as_deref(), Some("length" | "max_tokens"))
    }

    pub(super) fn describe_usage(&self) -> String {
        let part = |label: &str, value: Option<u64>| value.map(|v| format!("{label}={v}"));
        let parts = [
            part("prompt", self.prompt_tokens),
            part("completion", self.completion_tokens),
            part("total", self.total_tokens),
            part("cached", self.cached_prompt_tokens),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        if parts.is_empty() {
            "unknown".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// Validation error marking a summary the provider cut at its output cap (#3375).
/// A cut summary can pass text validation while missing its tail, so it is never
/// stored; the exact text is the marker `retry_invalid_compact_summary_if_possible`
/// matches to skip re-sending the same deterministic request.
const OUTPUT_CAP_SUMMARY_ERROR: &str =
    "Compaction summary was cut by the provider output cap; it is not stored and the request is not repeated.";

pub struct CompactResponseParams<'a> {
    pub active_sessions: &'a Arc<RwLock<HashMap<String, AgentSession>>>,
    pub event_dispatcher: &'a Arc<dyn AgentEventDispatcher>,
    pub session_repo: &'a Arc<dyn SessionRepository>,
    pub proxy_manager: &'a Arc<MCPServiceProxyManager>,
    pub session_id: &'a str,
    pub to_id: String,
    pub compacted_delta_count: usize,
    pub summary: String,
    pub stream_meta: Option<CompactStreamMeta>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactResponseOutcome {
    pub retried: bool,
}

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

async fn complete_compaction_with_hard_fallback(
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

/// Read the runtime-only `maxInputContext` override from `active_sessions`.
///
/// Returns `None` if the session is not in `active_sessions`, has no override,
/// or has a value of `0`.
pub async fn get_max_input_context_override(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Option<u64> {
    let active = active_sessions.read().await;
    active
        .get(session_id)
        .and_then(|session| session.max_input_context_override)
        .filter(|&tokens| tokens > 0)
        .map(|tokens| tokens as u64)
}

/// Read the runtime-only max-output-tokens override from `active_sessions`.
///
/// Returns `None` if the session is not in `active_sessions`, has no override,
/// or has a value of `0`.
pub async fn get_max_output_tokens_override(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Option<u32> {
    let active = active_sessions.read().await;
    active
        .get(session_id)
        .and_then(|session| session.max_output_tokens_override)
        .filter(|&tokens| tokens > 0)
}

impl AgentSessionManager {
    /// Get the runtime-only `maxInputContext` override for an active session.
    ///
    /// Returns `None` if the session is not active, has no override, or has `0`.
    pub async fn get_max_input_context_override(&self, session_id: &str) -> Option<u64> {
        get_max_input_context_override(&self.active_sessions, session_id).await
    }

    /// Get the runtime-only max-output-tokens override for an active session.
    ///
    /// Returns `None` if the session is not active, has no override, or has `0`.
    pub async fn get_max_output_tokens_override(&self, session_id: &str) -> Option<u32> {
        get_max_output_tokens_override(&self.active_sessions, session_id).await
    }

    /// Apply an optional session-scoped `maxInputContext` override (runtime-only).
    ///
    /// When `max_input_context` is `None`, this is a no-op. When `Some(0)`, returns
    /// an error. Used by Session API / Harbor to lower the compaction budget without
    /// mutating global UI settings.
    pub async fn set_max_input_context_override(
        &self,
        session_id: &str,
        max_input_context: Option<u64>,
    ) -> Result<(), String> {
        let Some(tokens) = max_input_context else {
            return Ok(());
        };
        if tokens == 0 {
            return Err("maxInputContext must be greater than 0".to_string());
        }
        let mut active = self.active_sessions.write().await;
        let Some(session) = active.get_mut(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };
        session.max_input_context_override = Some(tokens as usize);
        log::info!(
            "Set session maxInputContext override: session={}, value={}",
            session_id,
            tokens
        );
        Ok(())
    }

    /// Apply an optional session-scoped max-output-tokens override (runtime-only, #3342).
    ///
    /// When `max_output_tokens` is `None`, this is a no-op. When `Some(0)`, returns
    /// an error. Used by headless runs (`--max-output-tokens`) to cap one run's
    /// output without mutating the assistant config or the profile settings.
    pub async fn set_max_output_tokens_override(
        &self,
        session_id: &str,
        max_output_tokens: Option<u32>,
    ) -> Result<(), String> {
        let Some(tokens) = max_output_tokens else {
            return Ok(());
        };
        if tokens == 0 {
            return Err("maxOutputTokens must be greater than 0".to_string());
        }
        let mut active = self.active_sessions.write().await;
        let Some(session) = active.get_mut(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };
        session.max_output_tokens_override = Some(tokens);
        log::info!(
            "Set session maxOutputTokens override: session={}, value={}",
            session_id,
            tokens
        );
        Ok(())
    }

    /// Get compacted context for a session
    pub async fn get_compact_context(
        &self,
        session_id: &str,
    ) -> Result<Option<CompactContextRecord>, String> {
        get_compact_context(&self.active_sessions, session_id).await
    }

    pub async fn get_compact_context_view(
        &self,
        session_id: &str,
    ) -> Result<Option<CompactContextView>, String> {
        get_compact_context_view(&self.active_sessions, session_id).await
    }

    /// Save compacted context for a session
    pub async fn save_compact_context(
        &self,
        session_id: &str,
        record: CompactContextRecord,
    ) -> Result<(), String> {
        save_compact_context(&self.active_sessions, session_id, record).await
    }

    /// Handle a successful compact response from the frontend.
    pub async fn handle_compact_response(
        &self,
        session_id: &str,
        to_id: String,
        compacted_delta_count: usize,
        summary: String,
        stream_meta: Option<CompactStreamMeta>,
    ) -> Result<CompactResponseOutcome, String> {
        handle_compact_response(CompactResponseParams {
            active_sessions: &self.active_sessions,
            event_dispatcher: &self.events,
            session_repo: &self.session_repo,
            proxy_manager: &self.proxy_manager,
            session_id,
            to_id,
            compacted_delta_count,
            summary,
            stream_meta,
        })
        .await
    }

    /// Handle a compact error from the LLM service.
    pub async fn handle_compact_error(
        &self,
        session_id: String,
        error: crate::agent::llm::types::AgentRuntimeError,
        partial_output: Option<String>,
    ) -> Result<(), String> {
        self::recovery::handle_compact_error_with_dispatcher(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &self.events,
            session_id,
            error,
            partial_output,
        )
        .await
    }

    /// Trigger a non-resuming manual compaction pass for an already-active session.
    pub async fn trigger_manual_compaction(&self, session_id: &str) -> Result<bool, String> {
        crate::agent::llm::trigger_manual_compaction_for_session(
            &self.active_sessions,
            self.events.as_ref(),
            session_id,
        )
        .await
    }

    /// Wait until a session is no longer compacting.
    pub async fn wait_for_compaction_to_settle(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        wait_for_compaction_to_settle(&self.active_sessions, session_id, timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::state::build_test_session;

    #[tokio::test]
    async fn test_get_max_input_context_override() {
        let mut sessions = HashMap::new();

        let mut with_value = build_test_session("set");
        with_value.max_input_context_override = Some(32_000);
        sessions.insert("set".to_string(), with_value);

        let unset = build_test_session("unset");
        sessions.insert("unset".to_string(), unset);

        let mut zero = build_test_session("zero");
        zero.max_input_context_override = Some(0);
        sessions.insert("zero".to_string(), zero);

        let active = Arc::new(RwLock::new(sessions));

        assert_eq!(
            get_max_input_context_override(&active, "set").await,
            Some(32_000)
        );
        assert_eq!(get_max_input_context_override(&active, "unset").await, None);
        assert_eq!(get_max_input_context_override(&active, "zero").await, None);
        assert_eq!(
            get_max_input_context_override(&active, "missing").await,
            None
        );
    }

    #[tokio::test]
    async fn test_get_max_output_tokens_override() {
        let mut sessions = HashMap::new();

        let mut with_value = build_test_session("set");
        with_value.max_output_tokens_override = Some(4_096);
        sessions.insert("set".to_string(), with_value);

        let unset = build_test_session("unset");
        sessions.insert("unset".to_string(), unset);

        let mut zero = build_test_session("zero");
        zero.max_output_tokens_override = Some(0);
        sessions.insert("zero".to_string(), zero);

        let active = Arc::new(RwLock::new(sessions));

        assert_eq!(
            get_max_output_tokens_override(&active, "set").await,
            Some(4_096)
        );
        assert_eq!(get_max_output_tokens_override(&active, "unset").await, None);
        assert_eq!(get_max_output_tokens_override(&active, "zero").await, None);
        assert_eq!(
            get_max_output_tokens_override(&active, "missing").await,
            None
        );
    }
}
