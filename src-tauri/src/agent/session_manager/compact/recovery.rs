use super::persistence::{
    spawn_resume_completion, CompactSummaryPersistenceContext, CompactSummaryPersistenceData,
};
use super::{complete_compaction_with_hard_fallback, dump_partial_compaction_output_if_any};
use crate::agent::compact_recovery::handle_compact_error_state_with_raw_output;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::types::{
    AgentRuntimeError, AgentRuntimeErrorType, CompactStateEvent, CompactStatePhase,
};
use crate::agent::state::{AgentSession, CompactionRecoveryPhase, CompactionSnapshot};
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

const MAX_COMPACTION_RETRY_ATTEMPTS: u32 = 3;

/// Error-side budget-relatedness classification shared by the retry ladder and
/// the hard-fallback gate (#3378). Snapshot-side checks (workflow blocking,
/// DegradedTools) stay in [`should_retry_budget_related_blocking_compaction`].
///
/// `INVALID_CONTEXT_STATE` is a hard session-state failure produced by the
/// local preflight before any summary request is sent, so it is never
/// budget-related: neither the ladder nor the hard fallback may act on it.
fn is_budget_related_compaction_error(error: &AgentRuntimeError) -> bool {
    let error_code = error
        .details
        .as_ref()
        .and_then(|details| details.error_code.as_deref());

    // Hard session-state failure: no ownership-safe resume-fit split exists.
    // Retrying compact cannot create one — do not schedule another attempt.
    if matches!(error_code, Some("INVALID_CONTEXT_STATE")) {
        return false;
    }

    if matches!(error.error_type, AgentRuntimeErrorType::ContextLimitError) {
        return true;
    }

    if matches!(
        error_code,
        Some("CONTEXT_LIMIT_EXCEEDED") | Some("RUST_PREFLIGHT_CONTEXT_LIMIT")
    ) {
        return true;
    }

    // The overflow wordings are gone (#3377): a provider context overflow is
    // classified at the provider boundary as `ErrorKind::ContextOverflow` and
    // arrives above as `ContextLimitError`, so message matching is dead code.
    // One substring stays: an empty streamChat response is a provider error
    // inside the stream, which carries no HTTP status for `http_error` to
    // classify, and the compaction spec keeps it a retry signal while the
    // ladder phases remain (docs/specs/message-compaction.md:875).
    error
        .display_message
        .to_lowercase()
        .contains("empty response from streamchat")
}

pub fn should_retry_budget_related_blocking_compaction(
    snapshot: &CompactionSnapshot,
    error: &AgentRuntimeError,
) -> bool {
    if !snapshot.blocks_workflow()
        || matches!(
            snapshot.recovery_phase,
            CompactionRecoveryPhase::DegradedTools
        )
    {
        return false;
    }

    is_budget_related_compaction_error(error)
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_compact_error_with_dispatcher(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    event_dispatcher: &Arc<dyn AgentEventDispatcher>,
    session_id: String,
    error: AgentRuntimeError,
    partial_output: Option<String>,
) -> Result<(), String> {
    let dispatcher = event_dispatcher.as_ref();
    let (compaction, snapshot, session_name, model) = {
        let active = active_sessions.read().await;
        if let Some(session) = active.get(&session_id) {
            (
                Some(session.compaction.clone()),
                Some(session.compaction.snapshot().await),
                session
                    .metadata
                    .name
                    .clone()
                    .unwrap_or_else(|| session_id.chars().take(8).collect::<String>()),
                session.metadata.model.clone(),
            )
        } else {
            (
                None,
                None,
                session_id.chars().take(8).collect::<String>(),
                "unknown".to_string(),
            )
        }
    };

    let raw_output_path = match (&compaction, partial_output.as_deref()) {
        (Some(compaction), Some(partial)) => match compaction.current_request().await {
            Some(request) => {
                dump_partial_compaction_output_if_any(
                    &session_id,
                    &request.to_id,
                    partial,
                    &error.display_message,
                    compaction.summary_retry_count().await,
                    &model,
                )
                .await
            }
            None => None,
        },
        _ => None,
    };

    if let (Some(compaction), Some(snapshot)) = (compaction, snapshot) {
        if should_retry_budget_related_blocking_compaction(&snapshot, &error) {
            let transition_label = match snapshot.recovery_phase {
                CompactionRecoveryPhase::CacheAligned
                    if snapshot.retry_attempt < MAX_COMPACTION_RETRY_ATTEMPTS =>
                {
                    let retry_attempt = compaction.increment_retry_attempt().await;
                    format!("budget-retry-{}", retry_attempt)
                }
                CompactionRecoveryPhase::CacheAligned => {
                    compaction.transition_to_overflow_recovery().await;
                    "overflow-recovery".to_string()
                }
                CompactionRecoveryPhase::OverflowRecovery => {
                    compaction.transition_to_degraded_tools().await;
                    "degraded-tools".to_string()
                }
                CompactionRecoveryPhase::DegradedTools => unreachable!(),
            };
            compaction.clear_in_flight_state(false).await;
            dispatcher.emit_compact_state(CompactStateEvent {
                session_id: session_id.clone(),
                session_name: Some(session_name),
                compacting: false,
                awaiting_compact: false,
                phase: CompactStatePhase::Failed,
                error: Some(error.display_message.clone()),
                // The ladder advances to the next recovery step, so the UI
                // must not toast this failure (#3400).
                recovering: true,
            })?;
            log::warn!(
                "🔁 Advancing compaction overflow recovery after budget-related failure: session={}, next_step={}",
                session_id,
                transition_label
            );
            spawn_resume_completion(
                session_repo,
                active_sessions,
                proxy_manager,
                event_dispatcher,
                &session_id,
                "LLM completion after compaction overflow",
            );
            return Ok(());
        }

        if snapshot.blocks_workflow() {
            // Only budget-related failures get the deterministic hard-fallback
            // summary (#3378). A transient or fatal provider error must fail the
            // turn with the provider message and leave the stored compact context
            // unchanged, so it falls through to
            // `handle_compact_error_state_with_raw_output` below.
            if is_budget_related_compaction_error(&error) {
                if let Some(compact_event) = compaction.current_request().await {
                    return complete_compaction_with_hard_fallback(
                        CompactSummaryPersistenceContext {
                            data: CompactSummaryPersistenceData {
                                active_sessions,
                                session_id: &session_id,
                                session_name: Some(session_name),
                                to_id: compact_event.to_id.clone(),
                                compacted_delta_count: compact_event.compacted_delta_count,
                                telemetry_phase: crate::agent::compaction_telemetry::CompactionTelemetryPhase::HardFallback,
                                epoch_path: None,
                                fallback_path: None,
                                raw_output_path: raw_output_path.clone(),
                            },
                            event_dispatcher,
                            session_repo,
                            proxy_manager,
                        },
                        &error.display_message,
                        Some(&snapshot),
                    )
                    .await
                    .map(|_| ());
                }
            }
        }

        compaction.reset_recovery_progress().await;
    }

    handle_compact_error_state_with_raw_output(
        session_repo,
        active_sessions,
        dispatcher,
        session_id,
        error,
        raw_output_path,
    )
    .await
}
