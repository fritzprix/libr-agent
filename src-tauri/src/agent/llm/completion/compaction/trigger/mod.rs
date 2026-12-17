//! Preflight compaction trigger.
//!
//! Contract (see `docs/specs/message-compaction.md` §5.2):
//!
//! 1. Select a **resume-fit** split first (`select_resume_fit_compaction_split`).
//! 2. Iterate candidates deep → shallow; **skip** any split whose projected
//!    post-compact resume still exceeds `effective_input_budget`.
//! 3. Accept prepare() only for a resume-fit candidate — never commit a shallow
//!    checkpoint-seeded split merely because the compaction LLM input fitted.
//! 4. Log `checkpoint_seed_split_idx` separately from `preferred_split_idx` /
//!    `chosen_split_idx` so regressions are visible in production logs.
//! 5. Prepare candidates in two passes (#3299): first every candidate under the
//!    `CacheAligned` ladder only, then — only if nothing prepared — the full
//!    ladder. Any `CacheAligned` fit means the full ladder never runs. A session
//!    already escalated past `CacheAligned` (provider-side retries) skips pass 1
//!    and runs a single full-ladder pass from its persisted phase.

use crate::agent::events::AgentEventDispatcher;
use crate::agent::llm::completion::request::{
    normalize_request_messages, resolve_message_references,
};
use crate::agent::state::{AgentSession, CompactionRecoveryPhase};
use crate::models::chat::Message;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

mod dispatch;
mod search;
#[cfg(test)]
mod tests;

use search::search_split_candidates;

use super::diagnostics::log_preflight_split_boundary;
use super::preparation::{
    prepare_compaction_request_with_recovery_ladder, PrepareCompactionRequestInput,
    RecoveryLadderScope,
};
use super::selection::{
    build_resume_fit_split_candidates, derive_tail_recompaction_recovery_plan,
    estimate_post_compact_resume_tokens, select_resume_fit_compaction_split,
    COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
};

// Re-export public items to keep the external API and downstream imports stable.
pub use super::preparation::advance_compaction_overflow_recovery_step_for_testing;
pub use super::selection::{
    build_checkpoint_backoff_split_candidates_for_testing,
    derive_tail_recompaction_recovery_plan_for_testing,
    estimate_post_compact_resume_tokens_for_testing,
    find_preflight_compactable_end_exclusive_for_testing, find_resume_fit_split_idx_for_testing,
    has_prompt_checkpoint_compaction_target, preview_preflight_compaction_selection,
    select_resume_fit_compaction_split_for_testing, should_skip_same_tail_compaction,
    CompactionSelectionPreview, ResumeFitSplitSelection, TailRecompactionRecoveryPlan,
};

#[derive(Clone)]
pub(crate) struct PreflightCompactionTriggerInput<'a> {
    pub session_id: &'a str,
    pub session_name: &'a str,
    pub messages: &'a [Message],
    pub parent_request: Option<crate::agent::llm::types::CompactionParentRequest>,
    pub measured_output_tokens_reserve: usize,
    pub resume_completion_after_compact: bool,
}

/// Durable history for a compaction request.
///
/// Mirrors the normal completion path (#3300, #3546): crash-recovery
/// tombstones are kept there, transient recovery notes are excluded, and
/// request-layout scaffolding / compaction overlay messages never belong to
/// the summarized history.
fn filter_compaction_history_messages(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .filter(|message| {
            (!message.is_recovery_message() || message.is_recovery_tombstone())
                && !message.is_request_layout_scaffolding_message()
                && !message.is_compaction_overlay_message()
        })
        .cloned()
        .collect()
}

async fn load_merged_compaction_messages(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Result<(String, Vec<Message>), String> {
    // Snapshot under the global session-map guard, then drop the guard before
    // any async DB/filesystem I/O: holding `active_sessions` across
    // `resolve_agent_config` / `resolve_message_references` would block
    // concurrent writers (session creation, status updates, termination)
    // behind this read.
    let (session_name, metadata, history) = {
        let active = active_sessions.read().await;
        let session = active
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;

        let session_name = session
            .metadata
            .name
            .clone()
            .unwrap_or_else(|| session_id.chars().take(8).collect::<String>());
        let metadata = session.metadata.clone();
        let history = filter_compaction_history_messages(&session.messages.read().await);

        (session_name, metadata, history)
    };

    // Same normalization as the normal completion path (#3300):
    // `@file`/`@skill` references resolve against the same assistant
    // scope, so the compaction payload carries the same message bodies
    // the previous completion turn sent.
    let assistant_id = crate::agent::resolve_agent_config(&metadata)
        .await
        .ok()
        .and_then(|config| config.id);
    let messages = resolve_message_references(history, session_id, assistant_id.as_deref()).await;

    Ok((session_name, normalize_request_messages(messages)))
}

/// Attempt preflight compaction using resume-fit split selection.
///
/// Returns `Ok(true)` when a compact request was emitted. Does not treat
/// "compaction input fits" as success unless the candidate also passes the
/// post-compact resume budget check above.
pub(crate) async fn try_trigger_preflight_compaction(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    input: PreflightCompactionTriggerInput<'_>,
) -> Result<bool, String> {
    let PreflightCompactionTriggerInput {
        session_id,
        session_name,
        messages,
        parent_request,
        measured_output_tokens_reserve,
        resume_completion_after_compact,
    } = input;
    if messages.len() <= 1 {
        log::info!(
            "⏭️ Preflight compaction skipped (insufficient messages): session={}, count={}",
            session_id,
            messages.len()
        );
        return Ok(false);
    }

    let (compact_context_handle, compaction) = {
        let active = active_sessions.read().await;
        let session = active
            .get(session_id)
            .ok_or_else(|| format!("Session not found: {}", session_id))?;
        (session.compact_context.clone(), session.compaction.clone())
    };
    let compact_context_record = compact_context_handle.read().await.clone();
    let settings = crate::agent::llm::completion::load_context_management_settings_for_session(
        active_sessions,
        session_id,
    )
    .await;
    let current_context_limit = settings.max_input_context();
    let effective_input_budget = crate::agent::llm::token_utils::calculate_effective_input_budget(
        current_context_limit,
        measured_output_tokens_reserve,
    );

    let mut system_prompt_tokens = 0;
    let mut tools_tokens = 0;
    if let Some(ref parent) = parent_request {
        if let Some(ref prompt) = parent.system_prompt {
            system_prompt_tokens = crate::agent::llm::token_utils::estimate_text_tokens(prompt);
        }
        if let Some(ref tools) = parent.available_tools {
            if let Ok(json) = serde_json::to_string(tools) {
                tools_tokens = crate::agent::llm::token_utils::estimate_text_tokens(&json);
            }
        }
    } else {
        system_prompt_tokens = 2000;
        tools_tokens = 1500;
    }

    let compaction_limit = effective_input_budget
        .saturating_sub(system_prompt_tokens)
        .saturating_sub(tools_tokens)
        .saturating_sub(COMPACT_SUMMARY_PLACEHOLDER_TOKENS.max(measured_output_tokens_reserve));

    let resume_fit_selection = select_resume_fit_compaction_split(
        messages,
        compact_context_record.as_ref(),
        system_prompt_tokens,
        tools_tokens,
        effective_input_budget,
        Some(compaction_limit),
        measured_output_tokens_reserve,
    );
    let Some(resume_fit_selection) = resume_fit_selection else {
        log_preflight_split_boundary(session_id, messages, 0, "split_idx_zero");
        log::warn!(
            "⏭️ Preflight compaction skipped (no resume-fit split): session={}",
            session_id
        );
        return Ok(false);
    };

    let checkpoint_seed_split_idx = resume_fit_selection
        .checkpoint_seed_split_idx
        .unwrap_or(resume_fit_selection.chosen_split_idx);
    let preferred_split_idx = resume_fit_selection.chosen_split_idx;

    if preferred_split_idx == 0 {
        log_preflight_split_boundary(session_id, messages, 0, "split_idx_zero");
        log::warn!(
            "⏭️ Preflight compaction skipped (split_idx=0): session={}",
            session_id
        );
        return Ok(false);
    }

    let current_tail_id = messages.last().map(|message| message.id.clone());
    let last_compacted_tail = compaction.last_compacted_tail_id().await;
    if current_tail_id.as_deref() == last_compacted_tail.as_deref()
        && should_skip_same_tail_compaction(
            messages,
            compact_context_record.as_ref(),
            preferred_split_idx,
        )
    {
        log::info!(
            "⏭️ Preflight compaction skipped (same tail): session={}, tail={}, chosen_split_idx={}, message_count={}, last_compacted_tail={}",
            session_id,
            current_tail_id.as_deref().unwrap_or("?"),
            preferred_split_idx,
            messages.len(),
            last_compacted_tail.as_deref().unwrap_or("?")
        );
        return Ok(false);
    }

    let started_at_ms = chrono::Utc::now().timestamp_millis();
    let initial_retry_attempt = compaction.retry_attempt().await;
    let initial_recovery_phase = compaction.recovery_phase().await;
    let mut split_candidates = build_resume_fit_split_candidates(
        messages,
        compact_context_record.as_ref(),
        Some(checkpoint_seed_split_idx),
    );
    // Ensure the resume-fit preferred split is tried first among deep→shallow order.
    search::order_split_candidates(&mut split_candidates, preferred_split_idx);

    if split_candidates.is_empty() {
        return Err(format!(
            "No ownership-safe compaction split candidates available for session {}.",
            session_id
        ));
    }

    log::info!(
        "🪜 Preflight compaction split candidates: session={}, checkpoint_seed_split_idx={}, preferred_split_idx={}, projected_resume_tokens={}, effective_input_budget={}, candidates={:?}",
        session_id,
        checkpoint_seed_split_idx,
        preferred_split_idx,
        resume_fit_selection.projected_resume_tokens,
        effective_input_budget,
        split_candidates
    );

    // Dispatch PreCompact once per compaction attempt (before the split-backoff
    // and overflow-recovery ladder) with the actual trigger ("auto" vs "manual", #2925).
    let compact_trigger = pre_compact_trigger_label(resume_completion_after_compact);
    let pre_compact_params = build_pre_compact_params(session_id, compact_trigger);
    // The result is applied, not discarded (#3004): a `PreCompact` hook's
    // `additionalContext` is queued for the next LLM request of this session,
    // and a `continue: false` records its `stopReason` for the same request.
    let pre_compact_outcome = crate::services::hooks::dispatch_hook_event(
        crate::services::hooks::HookEvent::PreCompact,
        compact_trigger,
        &pre_compact_params,
        session_id,
    )
    .await;
    if let Err(reason) = apply_pre_compact_hook_outcome(session_id, &pre_compact_outcome) {
        log::info!(
            "⏭️ Compaction blocked/stopped by PreCompact hook: session={}, reason={}",
            session_id,
            reason
        );
        return Ok(false);
    }

    let mut prepared_attempt = None;
    let mut chosen_split_idx = preferred_split_idx;
    if let Some((split_idx, attempt)) = search_split_candidates(
        session_id,
        &split_candidates,
        effective_input_budget,
        initial_recovery_phase,
        |split_idx| {
            estimate_post_compact_resume_tokens(
                messages,
                split_idx,
                system_prompt_tokens,
                tools_tokens,
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS.max(measured_output_tokens_reserve),
            )
        },
        |split_idx, scope| {
            // Clone before the `async move` block: the future must own these
            // so the closure stays `FnMut` across candidates (#3299).
            let parent_request = parent_request.clone();
            let compact_context_record = compact_context_record.clone();
            async move {
                // Pass 1 starts the ladder at `CacheAligned` so the provider's
                // cached prefix survives (#3299); pass 2 resumes from the
                // session's persisted recovery state with the full ladder.
                let recovery_phase = match scope {
                    RecoveryLadderScope::CacheAlignedOnly => CompactionRecoveryPhase::CacheAligned,
                    RecoveryLadderScope::Full => initial_recovery_phase,
                };
                prepare_compaction_request_with_recovery_ladder(
                    active_sessions,
                    PrepareCompactionRequestInput {
                        session_id,
                        session_name,
                        messages,
                        split_idx,
                        measured_output_tokens_reserve,
                        parent_request,
                        compact_context_record,
                        started_at_ms,
                        resume_completion_after_compact,
                        recovery_phase,
                        retry_attempt: initial_retry_attempt,
                    },
                    recovery_phase,
                    initial_retry_attempt,
                    scope,
                )
                .await
            }
        },
    )
    .await
    {
        prepared_attempt = Some(attempt);
        chosen_split_idx = split_idx;
    }

    if prepared_attempt.is_none() {
        if let Some(recovery_plan) = derive_tail_recompaction_recovery_plan(
            messages,
            compact_context_record.as_ref(),
            preferred_split_idx,
        ) {
            let fallback_projected = estimate_post_compact_resume_tokens(
                messages,
                recovery_plan.fallback_split_idx,
                system_prompt_tokens,
                tools_tokens,
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS.max(measured_output_tokens_reserve),
            );
            if fallback_projected < effective_input_budget {
                log::warn!(
                    "🧯 Forcing tail re-compaction recovery after no-op incremental payload: session={}, preferred_split_idx={}, fallback_split_idx={}, compacted_to_idx={}, first_delta_message_idx={}, latest_request_start_idx={}, message_count={}",
                    session_id,
                    preferred_split_idx,
                    recovery_plan.fallback_split_idx,
                    recovery_plan.compacted_to_idx,
                    recovery_plan.first_delta_message_idx,
                    recovery_plan.latest_request_start_idx,
                    messages.len()
                );
                prepared_attempt = prepare_compaction_request_with_recovery_ladder(
                    active_sessions,
                    PrepareCompactionRequestInput {
                        session_id,
                        session_name,
                        messages,
                        split_idx: recovery_plan.fallback_split_idx,
                        measured_output_tokens_reserve,
                        parent_request: parent_request.clone(),
                        compact_context_record: compact_context_record.clone(),
                        started_at_ms,
                        resume_completion_after_compact,
                        recovery_phase:
                            crate::agent::state::CompactionRecoveryPhase::OverflowRecovery,
                        retry_attempt: 0,
                    },
                    crate::agent::state::CompactionRecoveryPhase::OverflowRecovery,
                    0,
                    RecoveryLadderScope::Full,
                )
                .await?;
                if prepared_attempt.is_some() {
                    chosen_split_idx = recovery_plan.fallback_split_idx;
                }
            }
        }
    }

    let Some(attempt) = prepared_attempt else {
        log::info!(
            "⏭️ Preflight compaction skipped (no new delta beyond previous summary): session={}, tail={}, preferred_split_idx={}, message_count={}, last_compacted_tail={}",
            session_id,
            current_tail_id.as_deref().unwrap_or("?"),
            preferred_split_idx,
            messages.len(),
            last_compacted_tail.as_deref().unwrap_or("?")
        );
        return Ok(false);
    };

    match dispatch::begin_and_emit_compaction(
        &compaction,
        dispatcher,
        session_id,
        session_name,
        resume_completion_after_compact,
        &attempt,
    )
    .await?
    {
        dispatch::CompactionDispatchOutcome::ReusedInFlight => return Ok(true),
        dispatch::CompactionDispatchOutcome::Started => {}
    }

    dispatch::log_compaction_triggered(dispatch::TriggeredLogArgs {
        session_id,
        resume_completion_after_compact,
        to_id: &attempt.prepared.compact_event.to_id,
        checkpoint_seed_split_idx,
        chosen_split_idx,
        compacted_delta_count: attempt.prepared.compacted_delta_count,
        reused_prior_summary: attempt.prepared.reused_prior_summary,
        projected_resume_tokens: estimate_post_compact_resume_tokens(
            messages,
            chosen_split_idx,
            system_prompt_tokens,
            tools_tokens,
            COMPACT_SUMMARY_PLACEHOLDER_TOKENS.max(measured_output_tokens_reserve),
        ),
        effective_input_budget,
        tail: current_tail_id.as_deref(),
        started_at_ms: attempt.prepared.started_at_ms,
    });

    Ok(true)
}

/// Shared setup for the session-level trigger wrappers (#3318): the preflight
/// and manual entries differed only in `resume_completion_after_compact`.
async fn trigger_compaction_for_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
    resume_completion_after_compact: bool,
) -> Result<bool, String> {
    let (session_name, merged_messages) =
        load_merged_compaction_messages(active_sessions, session_id).await?;
    // The summary request always sends `defaultMaxOutputTokens` as its max
    // output tokens (rust_executor/completion.rs), so that value is the
    // reserve for the budget and the resume-fit projection (#3374).
    let measured_output_tokens_reserve =
        crate::agent::llm::token_utils::configured_default_max_output_tokens().await as usize;
    try_trigger_preflight_compaction(
        active_sessions,
        dispatcher,
        PreflightCompactionTriggerInput {
            session_id,
            session_name: &session_name,
            messages: &merged_messages,
            parent_request: None,
            measured_output_tokens_reserve,
            resume_completion_after_compact,
        },
    )
    .await
}

pub async fn trigger_preflight_compaction_for_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<bool, String> {
    trigger_compaction_for_session(active_sessions, dispatcher, session_id, true).await
}

pub(crate) fn pre_compact_trigger_label(resume_completion_after_compact: bool) -> &'static str {
    if resume_completion_after_compact {
        "auto"
    } else {
        "manual"
    }
}

/// Builds the `PreCompact` hook envelope params at the emission site (#3277).
/// `source` and `trigger` are both set, matching `PostCompact`, so plugins
/// reading `.trigger` from the `PreCompact` input get "auto" or "manual".
pub(crate) fn build_pre_compact_params(
    session_id: &str,
    compact_trigger: &str,
) -> crate::services::hooks::HookEnvelopeParams {
    let mut params = crate::services::hooks::HookEnvelopeParams::new(
        session_id,
        std::path::PathBuf::from("."),
        crate::services::hooks::HookEvent::PreCompact,
    );
    params.compact_source = Some(compact_trigger.to_string());
    params.compact_trigger = Some(compact_trigger.to_string());
    params
}

pub async fn trigger_manual_compaction_for_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<bool, String> {
    trigger_compaction_for_session(active_sessions, dispatcher, session_id, false).await
}

/// Apply a `PreCompact` hook result (#3004 G1.4).
///
/// - `continue: false` stops compaction with `stopReason` (does not push to model context).
/// - `decision: "block"` blocks compaction with its reason.
/// - Otherwise `additionalContext` is queued for the next LLM request of this session.
pub(crate) fn apply_pre_compact_hook_outcome(
    session_id: &str,
    outcome: &crate::services::hooks::HookDispatchResult,
) -> Result<(), String> {
    if outcome.stops_processing {
        return Err(outcome.stop_message("PreCompact hook stopped processing."));
    }
    if outcome.decision == Some(crate::services::hooks::HookDecision::Block) {
        let reason = outcome
            .reason
            .clone()
            .filter(|r| !r.trim().is_empty())
            .unwrap_or_else(|| "PreCompact hook blocked compaction.".to_string());
        return Err(reason);
    }
    if let Some(ctx) = outcome.joined_additional_context() {
        crate::services::hooks::push_turn_hook_context(session_id, &ctx);
    }
    Ok(())
}
