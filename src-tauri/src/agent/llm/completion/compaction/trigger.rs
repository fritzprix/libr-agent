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
use crate::agent::state::{
    AgentSession, CompactionBeginOutcome, CompactionKind, CompactionRecoveryPhase,
    CompactionReuseOutcome,
};
use crate::models::chat::Message;
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::diagnostics::log_preflight_split_boundary;
use super::preparation::{
    prepare_compaction_request_with_recovery_ladder, PrepareCompactionRequestInput,
    PreparedCompactionAttempt, RecoveryLadderScope, MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS,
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
/// Mirrors the normal completion path (#3300): recovery messages are
/// excluded there at snapshot time, and request-layout scaffolding /
/// compaction overlay messages never belong to the summarized history.
fn filter_compaction_history_messages(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .filter(|message| {
            !message.is_recovery_message()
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
        .saturating_sub(COMPACT_SUMMARY_PLACEHOLDER_TOKENS);

    let resume_fit_selection = select_resume_fit_compaction_split(
        messages,
        compact_context_record.as_ref(),
        system_prompt_tokens,
        tools_tokens,
        effective_input_budget,
        Some(compaction_limit),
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
    if let Some(pos) = split_candidates
        .iter()
        .position(|&idx| idx == preferred_split_idx)
    {
        let preferred = split_candidates.remove(pos);
        split_candidates.insert(0, preferred);
    } else {
        split_candidates.insert(0, preferred_split_idx);
    }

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
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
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
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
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

    let Some(PreparedCompactionAttempt {
        prepared,
        recovery_phase,
        retry_attempt,
    }) = prepared_attempt
    else {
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

    let log_to_id = prepared.compact_event.to_id.clone();
    let compact_event = prepared.compact_event.clone();
    let kind = if resume_completion_after_compact {
        CompactionKind::Preflight
    } else {
        CompactionKind::Manual
    };
    match compaction
        .try_begin(
            kind,
            prepared.current_tail_id.clone(),
            prepared.started_at_ms,
        )
        .await
    {
        CompactionBeginOutcome::Started => {
            compaction
                .set_recovery_progress(recovery_phase, retry_attempt)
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
                .push_telemetry_event(
                    crate::agent::compaction_telemetry::CompactionTelemetryEventDraft {
                        phase:
                            crate::agent::compaction_telemetry::CompactionTelemetryPhase::Started,
                        to_id: Some(compact_event.to_id.clone()),
                        condensed_count: Some(compact_event.compacted_delta_count),
                        error: None,
                        epoch_path: None,
                        fallback_path: None,
                        raw_output_path: None,
                        prompt_tokens_before: None,
                        prompt_tokens_after_projection: None,
                    },
                )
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
                    .push_telemetry_event(
                        crate::agent::compaction_telemetry::CompactionTelemetryEventDraft {
                            phase:
                                crate::agent::compaction_telemetry::CompactionTelemetryPhase::Started,
                            to_id: Some(current_request.to_id),
                            condensed_count: Some(current_request.compacted_delta_count),
                            error: None,
                            epoch_path: None,
                            fallback_path: None,
                            raw_output_path: None,
                            prompt_tokens_before: None,
                            prompt_tokens_after_projection: None,
                        },
                    )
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
            return Ok(true);
        }
    }

    if resume_completion_after_compact {
        log::info!(
            "⏸️ Preflight compaction triggered: session={}, to_id={}, checkpoint_seed_split_idx={}, chosen_split_idx={}, compacted_delta_count={}, reused_prior_summary={}, projected_resume_tokens={}, effective_input_budget={}, tail={}, started_at_ms={}",
            session_id,
            log_to_id,
            checkpoint_seed_split_idx,
            chosen_split_idx,
            prepared.compacted_delta_count,
            prepared.reused_prior_summary,
            estimate_post_compact_resume_tokens(
                messages,
                chosen_split_idx,
                system_prompt_tokens,
                tools_tokens,
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
            ),
            effective_input_budget,
            current_tail_id.as_deref().unwrap_or("?"),
            prepared.started_at_ms
        );
    } else {
        log::info!(
            "🧰 Manual compaction triggered: session={}, to_id={}, checkpoint_seed_split_idx={}, chosen_split_idx={}, compacted_delta_count={}, reused_prior_summary={}, projected_resume_tokens={}, effective_input_budget={}, tail={}, started_at_ms={}",
            session_id,
            log_to_id,
            checkpoint_seed_split_idx,
            chosen_split_idx,
            prepared.compacted_delta_count,
            prepared.reused_prior_summary,
            estimate_post_compact_resume_tokens(
                messages,
                chosen_split_idx,
                system_prompt_tokens,
                tools_tokens,
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
            ),
            effective_input_budget,
            current_tail_id.as_deref().unwrap_or("?"),
            prepared.started_at_ms
        );
    }

    Ok(true)
}

pub async fn trigger_preflight_compaction_for_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    dispatcher: &dyn AgentEventDispatcher,
    session_id: &str,
) -> Result<bool, String> {
    let (session_name, merged_messages) =
        load_merged_compaction_messages(active_sessions, session_id).await?;
    let measured_output_tokens_reserve =
        crate::agent::llm::token_utils::derive_measured_output_tokens_reserve(
            &merged_messages,
            None,
        );
    try_trigger_preflight_compaction(
        active_sessions,
        dispatcher,
        PreflightCompactionTriggerInput {
            session_id,
            session_name: &session_name,
            messages: &merged_messages,
            parent_request: None,
            measured_output_tokens_reserve,
            resume_completion_after_compact: true,
        },
    )
    .await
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
    let (session_name, merged_messages) =
        load_merged_compaction_messages(active_sessions, session_id).await?;
    let measured_output_tokens_reserve =
        crate::agent::llm::token_utils::derive_measured_output_tokens_reserve(
            &merged_messages,
            None,
        );
    try_trigger_preflight_compaction(
        active_sessions,
        dispatcher,
        PreflightCompactionTriggerInput {
            session_id,
            session_name: &session_name,
            messages: &merged_messages,
            parent_request: None,
            measured_output_tokens_reserve,
            resume_completion_after_compact: false,
        },
    )
    .await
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

#[cfg(test)]
mod tests {
    use super::super::preparation::PreparedCompactionRequest;
    use super::{
        apply_pre_compact_hook_outcome, build_pre_compact_params, load_merged_compaction_messages,
        pre_compact_trigger_label, search_split_candidates, CompactionRecoveryPhase,
        PreparedCompactionAttempt, RecoveryLadderScope,
    };
    use crate::agent::llm::types::CompactRequest;
    use crate::models::chat::Message;
    use crate::services::hooks::{
        clear_hook_context, take_turn_hook_context, HookDecision, HookDispatchResult,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    fn fake_attempt(split_idx: usize) -> PreparedCompactionAttempt {
        PreparedCompactionAttempt {
            prepared: PreparedCompactionRequest {
                compact_event: CompactRequest {
                    session_id: "s".to_string(),
                    session_name: "session".to_string(),
                    messages: vec![Message::new_user_message(
                        "s".to_string(),
                        "message".to_string(),
                        None,
                        None,
                    )],
                    to_id: format!("to-{split_idx}"),
                    compacted_delta_count: 1,
                    parent_request: None,
                    resume_completion_after_compact: true,
                },
                started_at_ms: 0,
                current_tail_id: None,
                compacted_delta_count: 1,
                reused_prior_summary: false,
            },
            recovery_phase: CompactionRecoveryPhase::CacheAligned,
            retry_attempt: 0,
        }
    }

    // #3299 AC1: a CacheAligned fit on a shallower candidate must suppress the
    // full ladder for every other candidate — pass 1 sweeps all candidates first.
    #[tokio::test]
    async fn cache_aligned_fit_suppresses_full_ladder_for_other_candidates() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let recorded = calls.clone();
        let result = search_split_candidates(
            "s",
            &[10, 8, 6],
            100,
            CompactionRecoveryPhase::CacheAligned,
            |_| 50,
            |split_idx, scope| {
                let recorded = recorded.clone();
                async move {
                    recorded.borrow_mut().push((split_idx, scope));
                    if scope == RecoveryLadderScope::CacheAlignedOnly && split_idx == 6 {
                        return Ok(Some(fake_attempt(split_idx)));
                    }
                    Err("cache-aligned budget exhausted".to_string())
                }
            },
        )
        .await;

        assert_eq!(result.map(|(split_idx, _)| split_idx), Some(6));
        assert_eq!(
            *calls.borrow(),
            vec![
                (10, RecoveryLadderScope::CacheAlignedOnly),
                (8, RecoveryLadderScope::CacheAlignedOnly),
                (6, RecoveryLadderScope::CacheAlignedOnly),
            ]
        );
    }

    // #3299 AC2: the full ladder runs only after the CacheAligned pass fails
    // for every candidate; candidates failing the resume-fit guard stay skipped.
    #[tokio::test]
    async fn full_ladder_pass_runs_only_after_cache_aligned_pass_fails() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let recorded = calls.clone();
        let result = search_split_candidates(
            "s",
            &[10, 8],
            100,
            CompactionRecoveryPhase::CacheAligned,
            |split_idx| if split_idx == 10 { 50 } else { 500 },
            |split_idx, scope| {
                let recorded = recorded.clone();
                async move {
                    recorded.borrow_mut().push((split_idx, scope));
                    if scope == RecoveryLadderScope::Full {
                        return Ok(Some(fake_attempt(split_idx)));
                    }
                    Err("cache-aligned budget exhausted".to_string())
                }
            },
        )
        .await;

        assert_eq!(result.map(|(split_idx, _)| split_idx), Some(10));
        assert_eq!(
            *calls.borrow(),
            vec![
                (10, RecoveryLadderScope::CacheAlignedOnly),
                (10, RecoveryLadderScope::Full),
            ]
        );
    }

    // #3299: when every candidate no-ops in both passes, the search returns
    // None after fully trying the candidate list twice.
    #[tokio::test]
    async fn all_noop_candidates_return_none_after_both_passes() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let recorded = calls.clone();
        let result = search_split_candidates(
            "s",
            &[4, 2],
            100,
            CompactionRecoveryPhase::CacheAligned,
            |_| 10,
            |split_idx, scope| {
                let recorded = recorded.clone();
                async move {
                    recorded.borrow_mut().push((split_idx, scope));
                    Ok(None)
                }
            },
        )
        .await;

        assert!(result.is_none());
        assert_eq!(
            *calls.borrow(),
            vec![
                (4, RecoveryLadderScope::CacheAlignedOnly),
                (2, RecoveryLadderScope::CacheAlignedOnly),
                (4, RecoveryLadderScope::Full),
                (2, RecoveryLadderScope::Full),
            ]
        );
    }

    // Gatekeeper round 1 (G1.1): a session whose recovery phase already
    // escalated past `CacheAligned` (provider-side retries) must not be reset
    // back to `CacheAligned` — the cache-aligned pass is skipped entirely and
    // a single full-ladder pass runs from the persisted phase.
    #[tokio::test]
    async fn escalated_recovery_phase_skips_the_cache_aligned_pass() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let recorded = calls.clone();
        let result = search_split_candidates(
            "s",
            &[10, 8],
            100,
            CompactionRecoveryPhase::OverflowRecovery,
            |_| 50,
            |split_idx, scope| {
                let recorded = recorded.clone();
                async move {
                    recorded.borrow_mut().push((split_idx, scope));
                    Ok(Some(fake_attempt(split_idx)))
                }
            },
        )
        .await;

        assert_eq!(result.map(|(split_idx, _)| split_idx), Some(10));
        assert_eq!(*calls.borrow(), vec![(10, RecoveryLadderScope::Full)]);
    }

    #[test]
    fn pre_compact_trigger_distinguishes_auto_and_manual() {
        assert_eq!(pre_compact_trigger_label(true), "auto");
        assert_eq!(pre_compact_trigger_label(false), "manual");
    }

    // #3277: the PreCompact emission site must set `trigger` alongside `source`
    // so the dispatched input matches PostCompact.
    #[test]
    fn pre_compact_input_has_source_and_trigger() {
        for trigger in ["auto", "manual"] {
            let params = build_pre_compact_params("pre-compact-input-test", trigger);
            let value = crate::services::hooks::build_envelope_value(&params);
            assert_eq!(value["source"], trigger, "source for trigger={trigger}");
            assert_eq!(value["trigger"], trigger, "trigger for trigger={trigger}");
        }
    }

    #[test]
    fn pre_compact_queues_additional_context() {
        let sid = "pre-compact-ctx-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["preserve architecture notes".to_string()],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        };
        assert!(apply_pre_compact_hook_outcome(sid, &outcome).is_ok());
        assert_eq!(
            take_turn_hook_context(sid).as_deref(),
            Some("preserve architecture notes")
        );
        clear_hook_context(sid);
    }

    #[test]
    fn pre_compact_block_prevents_compaction_and_drops_context() {
        let sid = "pre-compact-block-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["should not be queued".to_string()],
            decision: Some(HookDecision::Block),
            reason: Some("active transaction in progress".to_string()),
            updated_input: None,
            stop_reason: None,
            stops_processing: false,
            display_content: None,
        };
        let err = apply_pre_compact_hook_outcome(sid, &outcome).unwrap_err();
        assert_eq!(err, "active transaction in progress");
        assert!(take_turn_hook_context(sid).is_none());
        clear_hook_context(sid);
    }

    #[test]
    fn pre_compact_stop_prevents_compaction_without_pushing_model_context() {
        let sid = "pre-compact-stop-test";
        clear_hook_context(sid);
        let outcome = HookDispatchResult {
            additional_context: vec!["must not leak".to_string()],
            decision: None,
            reason: None,
            updated_input: None,
            stop_reason: Some("budget limit reached".to_string()),
            stops_processing: true,
            display_content: None,
        };
        let err = apply_pre_compact_hook_outcome(sid, &outcome).unwrap_err();
        assert_eq!(err, "budget limit reached");
        assert!(take_turn_hook_context(sid).is_none());
        clear_hook_context(sid);
    }

    // #3300: the compaction history must be normalized exactly like the
    // normal completion path — recovery messages excluded, `@file`/`@skill`
    // references resolved — so the compaction payload carries the same
    // message bodies the previous completion turn sent.
    #[tokio::test]
    async fn load_merged_compaction_messages_matches_normal_completion_normalization() {
        use crate::agent::state::build_test_session;
        use crate::mcp::types::MCPContent;
        use crate::models::chat::{Message, MessageSource};
        use std::collections::HashMap;
        use std::sync::Arc;
        use tokio::sync::RwLock;

        fn make_message(id: &str, role: &str, text: &str, source: MessageSource) -> Message {
            Message {
                id: id.to_string(),
                session_id: "norm-session".to_string(),
                role: role.to_string(),
                content: vec![MCPContent::Text {
                    text: text.to_string(),
                }],
                tool_calls: None,
                tool_call_id: None,
                is_streaming: None,
                thinking: None,
                thinking_signature: None,
                assistant_id: None,
                attachments: None,
                tool_use: None,
                usage: None,
                prompt_tokens: None,
                created_at: 1,
                updated_at: 1,
                source: Some(source),
                error: None,
                metadata: None,
            }
        }

        fn merged_text(message: &Message) -> String {
            message
                .content
                .iter()
                .filter_map(|content| match content {
                    MCPContent::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        }

        let session = build_test_session("norm-session");
        *session.messages.write().await = vec![
            make_message("u1", "user", "plain request", MessageSource::Ui),
            make_message("a1", "assistant", "plain reply", MessageSource::Assistant),
            make_message("r1", "user", "transient recovery", MessageSource::Recovery),
            make_message("sc1", "user", "volatile sc", MessageSource::SessionContext),
            make_message(
                "ov1",
                "user",
                "stale overlay",
                MessageSource::CompactionInstruction,
            ),
            make_message(
                "u2",
                "user",
                "see @file:missing-ref.md for details",
                MessageSource::Ui,
            ),
        ];
        let mut map = HashMap::new();
        map.insert(session.metadata.id.clone(), session);
        let active = Arc::new(RwLock::new(map));

        let (session_name, merged) = load_merged_compaction_messages(&active, "norm-session")
            .await
            .expect("load should succeed");

        assert_eq!(session_name, "norm-ses");
        let ids: Vec<&str> = merged.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["u1", "a1", "u2"]);
        assert!(merged.iter().all(|m| !m.is_recovery_message()));
        assert!(merged
            .iter()
            .all(|m| !m.is_request_layout_scaffolding_message()));
        assert!(merged.iter().all(|m| !m.is_compaction_overlay_message()));
        assert_eq!(merged_text(&merged[1]), "plain reply");

        // The `@file` reference went through the same resolver as normal
        // completions: with no session manager in a unit test the token stays
        // unresolved and receives the standard not-found notice.
        let resolved_text = merged_text(&merged[2]);
        assert!(resolved_text.contains("could not be resolved"));
        assert!(resolved_text.contains("@file:missing-ref.md"));
    }
}
