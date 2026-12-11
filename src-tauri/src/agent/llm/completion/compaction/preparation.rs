//! Compaction request preparation and overflow recovery ladder.
//!
//! # Resume-boundary invariant (must not regress)
//!
//! `split_idx` / `to_id` are chosen by resume-fit selection in `selection` /
//! `trigger`. This module may shrink the **compaction LLM input** (drop older
//! prefix messages, degrade tools, etc.) so the summarizer request fits, but it
//! must **never** move the resume boundary:
//!
//! ```text
//! to_id == messages[split_idx - 1].id   // fixed for the attempt
//! messages[split_idx..]                // live tail after compact
//! ```
//!
//! Fitting the summarizer payload is independent of making the next normal
//! completion fit — that is already decided by resume-fit before prepare runs.
//! See `docs/specs/message-compaction.md` §5.2 step 6.

use crate::agent::llm::types::{CompactRequest, CompactionParentRequest};
use crate::agent::llm::{provider_uses_synthetic_session_context, SessionContextBlock};
use crate::agent::state::{AgentSession, CompactionRecoveryPhase};
use crate::mcp::types::MCPTool;
use crate::models::chat::Message;
use crate::repositories::CompactContextRecord;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::diagnostics::log_compaction_input_diagnostics;
use super::hints::load_compaction_planning_seeds;
use super::payload::{
    apply_compaction_retry_budget, build_compaction_request_payload,
    build_overflow_recovery_compaction_messages, estimate_compaction_non_message_tokens,
    fit_compaction_request_messages_to_limit, CompactionRequestPayload,
};

pub(super) const MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS: u32 = 3;
/// Upper bound on unique split candidates tried per preflight. Resume-fit ordering
/// already prefers deep splits; this only caps pathological candidate lists.
/// Must stay high enough that deep resume-fit candidates are not truncated away
/// before a shallow checkpoint seed is considered.
pub(super) const MAX_COMPACTION_SPLIT_BACKOFF_ATTEMPTS: usize = 64;

/// After payload fit, zero new messages means the summarizer would only rewrite
/// an existing handoff. Callers must skip the compaction LLM and persist path.
pub(crate) fn should_noop_empty_compaction_delta(compacted_delta_count: usize) -> bool {
    compacted_delta_count == 0
}

/// Stable error code for empty-delta abort (telemetry + UI). Keep in sync with
/// frontend silent-dismiss handling in `compact-listener.ts`.
pub(crate) const EMPTY_DELTA_NOOP_ERROR: &str = "empty_delta_noop";

/// Empty-after-fit should only become a hard no-op once the soft-retry ladder
/// cannot free more budget (e.g. via `DegradedTools`). Earlier phases return
/// `false` so prepare reports `Err` and the ladder advances.
fn should_abort_empty_delta_as_noop(
    recovery_phase: CompactionRecoveryPhase,
    retry_attempt: u32,
) -> bool {
    advance_compaction_overflow_recovery_step(recovery_phase, retry_attempt).is_none()
}

pub(super) struct PreparedCompactionRequest {
    pub compact_event: CompactRequest,
    pub started_at_ms: i64,
    pub current_tail_id: Option<String>,
    pub compacted_delta_count: usize,
    pub reused_prior_summary: bool,
}

pub(super) struct PreparedCompactionAttempt {
    pub prepared: PreparedCompactionRequest,
    pub recovery_phase: CompactionRecoveryPhase,
    pub retry_attempt: u32,
}

#[derive(Clone)]
pub(super) struct PrepareCompactionRequestInput<'a> {
    pub session_id: &'a str,
    pub session_name: &'a str,
    pub messages: &'a [Message],
    pub split_idx: usize,
    pub measured_output_tokens_reserve: usize,
    pub parent_request: Option<CompactionParentRequest>,
    pub compact_context_record: Option<CompactContextRecord>,
    pub started_at_ms: i64,
    pub resume_completion_after_compact: bool,
    pub recovery_phase: CompactionRecoveryPhase,
    pub retry_attempt: u32,
}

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

fn degrade_tools_for_overflow_recovery(tools: &[MCPTool]) -> Vec<MCPTool> {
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

async fn resolve_parent_request(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    explicit_parent_request: Option<CompactionParentRequest>,
) -> Option<CompactionParentRequest> {
    if explicit_parent_request.is_some() {
        return explicit_parent_request;
    }

    let (request_handle, runtime_config) = {
        let active = active_sessions.read().await;
        let session = active.get(session_id)?;
        (
            session.last_completion_request.clone(),
            (
                session.metadata.provider.clone(),
                session.metadata.model.clone(),
            ),
        )
    };

    let request = request_handle.read().await.clone();
    if request.is_some() {
        return request;
    }

    // Manual and preflight compaction pass no explicit parent, and a session
    // loaded without a completion since startup has no `last_completion_request`
    // either. The frontend used to fall back to its preferred model here; the
    // backend answers with the session's current provider and model instead.
    let (provider, model) = runtime_config;
    if provider.trim().is_empty() || model.trim().is_empty() {
        return None;
    }
    Some(CompactionParentRequest {
        model,
        provider,
        system_prompt: None,
        session_context: None,
        available_tools: None,
    })
}

/// Re-inserts the epoch-frozen `<session-context>` blocks (#3384) of the
/// stored epoch state into the compacted payload, each right before its
/// anchor message and in stored order, byte-identical to the last normal
/// request. Blocks whose anchor message the payload dropped are skipped —
/// the anchor and its block leave the prefix together, and the next normal
/// request's epoch validation replaces the block anyway.
async fn restore_frozen_session_context_blocks(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
    compact_messages: Vec<Message>,
) -> Vec<Message> {
    let blocks: Vec<SessionContextBlock> = {
        let active = active_sessions.read().await;
        match active.get(session_id) {
            Some(session) => session
                .session_context_epoch
                .read()
                .await
                .as_ref()
                .map(|state| state.blocks.clone())
                .unwrap_or_default(),
            None => Vec::new(),
        }
    };
    if blocks.is_empty() {
        return compact_messages;
    }
    let block_messages: Vec<Message> = blocks
        .iter()
        .map(|block| crate::agent::llm::frozen_session_context_block_message(session_id, block))
        .collect();
    let mut out: Vec<Message> = Vec::with_capacity(compact_messages.len() + block_messages.len());
    for message in compact_messages {
        for (block_index, block) in blocks.iter().enumerate() {
            if block.anchor_message_id == message.id {
                out.push(block_messages[block_index].clone());
            }
        }
        out.push(message);
    }
    out
}

async fn prepare_compaction_request(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    input: PrepareCompactionRequestInput<'_>,
) -> Result<Option<PreparedCompactionRequest>, String> {
    let PrepareCompactionRequestInput {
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
        retry_attempt,
    } = input;

    // Snapshot goal/todos before clear_todos_after_successful_compaction runs post-persist.
    let planning_seeds = load_compaction_planning_seeds(session_id).await;

    let Some(CompactionRequestPayload {
        compact_messages: base_compact_messages,
        to_id,
        compacted_delta_count,
        reused_prior_summary,
    }) = build_compaction_request_payload(
        session_id,
        messages,
        split_idx,
        compact_context_record.as_ref(),
        started_at_ms,
        planning_seeds,
    )
    else {
        let compact_record_summary = compact_context_record.as_ref().map(|record| {
            let compacted_to_idx = messages
                .iter()
                .position(|message| message.id == record.to_id);
            let first_delta_message_idx = compacted_to_idx.map(|idx| idx.saturating_add(1));
            format!(
                "to_id={}, compacted_to_idx={:?}, first_delta_message_idx={:?}",
                record.to_id, compacted_to_idx, first_delta_message_idx
            )
        });
        log::warn!(
            "⏭️ Preflight compaction payload build returned no-op: session={}, split_idx={}, message_count={}, compact_record={:?}",
            session_id,
            split_idx,
            messages.len(),
            compact_record_summary
        );
        return Ok(None);
    };

    let settings = crate::agent::llm::completion::load_context_management_settings_for_session(
        active_sessions,
        session_id,
    )
    .await;
    let safe_input_token_limit = settings.max_input_context();
    let base_effective_input_budget =
        crate::agent::llm::token_utils::calculate_effective_input_budget(
            safe_input_token_limit,
            measured_output_tokens_reserve,
        );
    let effective_input_token_limit =
        apply_compaction_retry_budget(base_effective_input_budget, retry_attempt);
    let resolved_parent_request =
        resolve_parent_request(active_sessions, session_id, parent_request).await;
    // Cache alignment (#3300, #3384): the compaction request must reuse the
    // provider-cached prefix from the previous completion turn byte-for-byte.
    // Re-running the request layout here would inject a fresh volatile
    // `<session-context>` into the middle of the compacted prefix (synthetic
    // SC providers) or prepend it to an earlier real user message in place
    // (Groq/Cerebras), breaking the cached prefix at that point. The
    // compaction instruction never references session context, so the
    // summarizer does not need it: keep the parent's system prompt and the
    // compacted messages as the payload builder produced them, and restore
    // only the epoch-frozen session-context blocks below so the prefix that
    // the provider cached on the previous turn survives untouched.
    let final_compact_messages = base_compact_messages.clone();
    let final_parent_request = resolved_parent_request;
    let final_parent_request = match (recovery_phase, final_parent_request) {
        // Only DegradedTools may strip verbose schemas. CacheAligned /
        // OverflowRecovery keep the full parent tool list so provider prompt
        // caches can reuse the prior turn's tool-declaration prefix (#1797).
        (CompactionRecoveryPhase::DegradedTools, Some(mut request)) => {
            request.available_tools = request
                .available_tools
                .as_ref()
                .map(|tools| degrade_tools_for_overflow_recovery(tools));
            Some(request)
        }
        (_, request) => request,
    };
    let (system_prompt_tokens, tools_tokens) =
        estimate_compaction_non_message_tokens(final_parent_request.as_ref());
    let provider_id = final_parent_request
        .as_ref()
        .map(|request| request.provider.as_str())
        .unwrap_or("openai");
    // Epoch-frozen session-context blocks (#3384): re-insert the frozen
    // blocks whose anchors survived in the payload, byte-identical to the
    // last normal request, so the provider's cached prefix does not break
    // where a block used to sit. Blocks whose anchor message the payload
    // dropped are skipped. Groq/Cerebras prepend the real session context
    // into a user message instead of frozen blocks, so their payload stays
    // untouched.
    let final_compact_messages = if provider_uses_synthetic_session_context(provider_id) {
        restore_frozen_session_context_blocks(active_sessions, session_id, final_compact_messages)
            .await
    } else {
        final_compact_messages
    };
    let compact_messages = match recovery_phase {
        CompactionRecoveryPhase::CacheAligned => fit_compaction_request_messages_to_limit(
            &final_compact_messages,
            provider_id,
            effective_input_token_limit,
            system_prompt_tokens,
            tools_tokens,
        )?,
        CompactionRecoveryPhase::OverflowRecovery | CompactionRecoveryPhase::DegradedTools => {
            build_overflow_recovery_compaction_messages(
                &final_compact_messages,
                provider_id,
                effective_input_token_limit,
                system_prompt_tokens,
                tools_tokens,
            )?
        }
    };

    log_compaction_input_diagnostics(
        session_id,
        provider_id,
        recovery_phase,
        retry_attempt,
        base_compact_messages.len(),
        final_compact_messages.len(),
        &compact_messages,
    );

    // Payload fitting may drop older compaction-input messages, but the resume
    // boundary (`to_id` / split_idx) must stay exactly as selected by resume-fit.
    let boundary_to_id = to_id;
    debug_assert_eq!(
        messages
            .get(split_idx.saturating_sub(1))
            .map(|message| message.id.as_str()),
        Some(boundary_to_id.as_str()),
        "compaction to_id must match the chosen resume-fit split boundary"
    );

    let mut final_compacted_delta_count = compacted_delta_count;

    if !compact_messages.is_empty() {
        // Count how many delta messages are actually in compact_messages
        // (excluding the compaction instruction/overlay at the end).
        let delta_only_count = compact_messages
            .iter()
            .filter(|m| {
                !m.is_compaction_overlay_message()
                    && !m.is_compact_summary()
                    && !m.is_request_layout_scaffolding_message()
            })
            .count();
        final_compacted_delta_count = delta_only_count;
    }

    if final_compacted_delta_count != compacted_delta_count {
        log::info!(
            "📐 Compaction payload shrunken, adjusting delta metadata: session={}, to_id={}, split_idx={}, compacted_delta_count: {} -> {} (resume boundary unchanged)",
            session_id,
            boundary_to_id,
            split_idx,
            compacted_delta_count,
            final_compacted_delta_count
        );
    }

    // Fitting can leave only prior summary + instruction (no new messages).
    // Prefer advancing the recovery ladder (e.g. DegradedTools) before treating
    // this as a hard no-op that skips the compaction LLM entirely.
    if should_noop_empty_compaction_delta(final_compacted_delta_count) {
        if !should_abort_empty_delta_as_noop(recovery_phase, retry_attempt) {
            return Err(format!(
                "empty_delta_after_fit: no new messages remain after payload fit \
                 (phase={:?}, retry_attempt={}); advancing recovery ladder",
                recovery_phase, retry_attempt
            ));
        }
        log::info!(
            "⏭️ Compaction prepare no-op (empty delta after fit): session={}, to_id={}, split_idx={}, reused_prior_summary={}, recovery_phase={:?}",
            session_id,
            boundary_to_id,
            split_idx,
            reused_prior_summary,
            recovery_phase
        );
        return Ok(None);
    }

    if retry_attempt > 0 {
        log::warn!(
            "🔧 Applying compaction retry budget: session={}, retry_attempt={}, safe_input_token_limit={}, measured_output_tokens_reserve={}, base_effective_input_budget={}, effective_input_token_limit={}",
            session_id,
            retry_attempt,
            safe_input_token_limit,
            measured_output_tokens_reserve,
            base_effective_input_budget,
            effective_input_token_limit
        );
    }
    if !matches!(recovery_phase, CompactionRecoveryPhase::CacheAligned) {
        log::warn!(
            "🩹 Applying compaction overflow recovery: session={}, recovery_phase={:?}, tools_degraded={}",
            session_id,
            recovery_phase,
            matches!(recovery_phase, CompactionRecoveryPhase::DegradedTools)
        );
    }

    Ok(Some(PreparedCompactionRequest {
        compact_event: CompactRequest {
            session_id: session_id.to_string(),
            session_name: session_name.to_string(),
            messages: compact_messages,
            to_id: boundary_to_id,
            compacted_delta_count: final_compacted_delta_count,
            parent_request: final_parent_request,
            resume_completion_after_compact,
        },
        started_at_ms,
        current_tail_id: messages.last().map(|message| message.id.clone()),
        compacted_delta_count: final_compacted_delta_count,
        reused_prior_summary,
    }))
}

/// How far the recovery ladder may escalate past `CacheAligned` (#3299).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RecoveryLadderScope {
    /// Retry the `CacheAligned` budget only; exhausting it is a failure for
    /// this split, never an escalation into overflow recovery. The caller
    /// decides between a shallower split and the full-ladder pass.
    CacheAlignedOnly,
    /// The full ladder: `CacheAligned` -> `OverflowRecovery` -> `DegradedTools`.
    Full,
}

pub(super) async fn prepare_compaction_request_with_recovery_ladder(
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
    use super::{
        prepare_compaction_request, prepare_compaction_request_with_recovery_ladder,
        resolve_parent_request, should_abort_empty_delta_as_noop,
        should_noop_empty_compaction_delta, PrepareCompactionRequestInput, RecoveryLadderScope,
        MAX_COMPACTION_BUDGET_RETRY_ATTEMPTS,
    };
    use crate::agent::llm::types::CompactionParentRequest;
    use crate::agent::llm::{
        frozen_session_context_block_message, provider_uses_synthetic_session_context,
        SessionContextBlock, SessionContextEpochState,
    };
    use crate::agent::state::{build_test_session, AgentSession, CompactionRecoveryPhase};
    use crate::mcp::types::MCPContent;
    use crate::models::chat::{Message, MessageSource};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn active_with(session: AgentSession) -> Arc<RwLock<HashMap<String, AgentSession>>> {
        let mut map = HashMap::new();
        map.insert(session.metadata.id.clone(), session);
        Arc::new(RwLock::new(map))
    }

    #[tokio::test]
    async fn manual_compaction_resolves_a_parent_in_a_freshly_loaded_session() {
        // Manual compaction passes no explicit parent, and a session loaded
        // without a completion since startup has no `last_completion_request`
        // yet; the session's provider and model must fill the parent instead
        // of failing with RUST_EXECUTOR_NO_COMPACTION_PARENT.
        let active = active_with(build_test_session("fresh-session"));

        let parent = resolve_parent_request(&active, "fresh-session", None).await;

        let parent =
            parent.expect("the session's provider and model should fill the parent request");
        assert_eq!(parent.provider, "openai");
        assert_eq!(parent.model, "gpt-5.4");
    }

    #[tokio::test]
    async fn a_last_completion_request_still_wins_over_the_session_model() {
        let session = build_test_session("used-session");
        *session.last_completion_request.write().await = Some(CompactionParentRequest {
            model: "claude-sonnet-4-5".to_string(),
            provider: "anthropic".to_string(),
            system_prompt: None,
            session_context: None,
            available_tools: None,
        });
        let active = active_with(session);

        let parent = resolve_parent_request(&active, "used-session", None)
            .await
            .unwrap();

        assert_eq!(parent.provider, "anthropic");
        assert_eq!(parent.model, "claude-sonnet-4-5");
    }

    #[tokio::test]
    async fn a_session_without_provider_or_model_keeps_the_no_parent_error() {
        let mut session = build_test_session("unconfigured-session");
        session.metadata.provider = String::new();
        session.metadata.model = String::new();
        let active = active_with(session);

        assert!(
            resolve_parent_request(&active, "unconfigured-session", None)
                .await
                .is_none()
        );
    }

    #[test]
    fn empty_delta_count_is_noop() {
        assert!(should_noop_empty_compaction_delta(0));
        assert!(!should_noop_empty_compaction_delta(1));
        assert!(!should_noop_empty_compaction_delta(12));
    }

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
    // `RecoveryLadderScope` guard through the real `preparation.rs` +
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

    /// `get_settings_repository()` panics when unset; settings reads degrade to
    /// defaults when the settings table is absent, so an empty temp-file DB is
    /// enough. Serialized with the other global-state tests via the shared
    /// mutex.
    async fn init_settings_repository_for_test() {
        static DB_DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = DB_DIR.get_or_init(|| {
            tempfile::Builder::new()
                .prefix("libragent_ladder_scope_test")
                .tempdir()
                .expect("failed to create test database directory")
        });
        let db_path = dir.path().join("settings.db");
        let mut options = sea_orm::ConnectOptions::new(format!(
            "sqlite://{}?mode=rwc",
            db_path.to_string_lossy().replace('\\', "/")
        ));
        options.max_connections(1);
        let db = sea_orm::Database::connect(options)
            .await
            .expect("failed to connect to test database");
        crate::state::set_settings_repository(crate::repositories::SqliteSettingsRepository::new(
            db,
        ));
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

    fn prepare_test_message(id: &str, role: &str, text: &str, source: MessageSource) -> Message {
        Message {
            id: id.to_string(),
            session_id: "cache-aligned-session".to_string(),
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

    fn prepare_test_text(message: &Message) -> String {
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

    // #3300: the compaction request must reuse the provider-cached prefix
    // byte-for-byte. A fresh volatile `<session-context>` may not be spliced
    // into the compacted prefix (synthetic SC providers) nor prepended to an
    // earlier real user message in place (Groq/Cerebras), and the parent's
    // system prompt must stay untouched.
    #[tokio::test]
    async fn compaction_prepare_never_injects_fresh_session_context() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        for provider in ["openai", "groq"] {
            let session = build_test_session("cache-aligned-session");
            let active = active_with(session);
            let messages = vec![
                prepare_test_message("u1", "user", "first request", MessageSource::Ui),
                prepare_test_message("a1", "assistant", "first reply", MessageSource::Assistant),
                prepare_test_message("u2", "user", "tail question", MessageSource::Ui),
            ];
            let parent = CompactionParentRequest {
                model: "gpt-5.4".to_string(),
                provider: provider.to_string(),
                system_prompt: Some("stable system prompt".to_string()),
                session_context: Some("VOLATILE-SC-MARKER".to_string()),
                available_tools: None,
            };

            let prepared = prepare_compaction_request(
                &active,
                PrepareCompactionRequestInput {
                    session_id: "cache-aligned-session",
                    session_name: "cache aligned",
                    messages: &messages,
                    // Residual tail: messages[2..] survives the compaction.
                    split_idx: 2,
                    measured_output_tokens_reserve: 0,
                    parent_request: Some(parent),
                    compact_context_record: None,
                    started_at_ms: 1,
                    resume_completion_after_compact: true,
                    recovery_phase: CompactionRecoveryPhase::CacheAligned,
                    retry_attempt: 0,
                },
            )
            .await
            .expect("prepare should succeed")
            .expect("payload should produce a prepared request");

            let compact = &prepared.compact_event.messages;
            assert!(
                compact
                    .iter()
                    .all(|message| !message.is_request_layout_scaffolding_message()),
                "{provider}: no synthetic session-context message may be spliced in"
            );
            assert!(
                compact
                    .iter()
                    .all(|message| !prepare_test_text(message).contains("VOLATILE-SC-MARKER")),
                "{provider}: no volatile session-context text may enter the payload"
            );
            // Earlier messages stay byte-identical to the cached turn N-1 prefix.
            assert_eq!(compact.first().map(|m| m.id.as_str()), Some("u1"));
            assert_eq!(prepare_test_text(compact.first().unwrap()), "first request");
            assert_eq!(compact.get(1).map(|m| m.id.as_str()), Some("a1"));
            // The compaction overlay stays last and the resume boundary is unchanged.
            assert!(compact.last().unwrap().is_compaction_overlay_message());
            assert_eq!(prepared.compact_event.to_id, "a1");
            let parent_out = prepared
                .compact_event
                .parent_request
                .as_ref()
                .expect("parent request should be preserved");
            assert_eq!(
                parent_out.system_prompt.as_deref(),
                Some("stable system prompt")
            );
        }
    }

    // #3384 acceptance 9: the epoch-frozen session-context blocks inside the
    // compacted range stay in the payload at the same places, byte-identical
    // to the last normal request, and no fresh SC is added. Non-synthetic
    // providers (Groq/Cerebras) keep a block-free payload.
    #[tokio::test]
    async fn compaction_prepare_restores_frozen_session_context_blocks_in_place() {
        let _guard = crate::state::lock_test_global_state().await;
        init_settings_repository_for_test().await;
        for provider in ["openai", "groq"] {
            let block = SessionContextBlock {
                id: format!("{provider}-session-context-a1-0"),
                anchor_message_id: "a1".to_string(),
                text: "<session-context>FROZEN-BLOCK-TEXT</session-context>".to_string(),
            };
            let session = build_test_session("cache-aligned-session");
            *session.session_context_epoch.write().await = Some(SessionContextEpochState {
                compact_record_id: None,
                sections: std::collections::BTreeMap::new(),
                blocks: vec![block.clone()],
            });
            let active = active_with(session);
            let messages = vec![
                prepare_test_message("u1", "user", "first request", MessageSource::Ui),
                prepare_test_message("a1", "assistant", "first reply", MessageSource::Assistant),
                prepare_test_message("u2", "user", "tail question", MessageSource::Ui),
            ];
            let parent = CompactionParentRequest {
                model: "gpt-5.4".to_string(),
                provider: provider.to_string(),
                system_prompt: Some("stable system prompt".to_string()),
                session_context: Some("VOLATILE-SC-MARKER".to_string()),
                available_tools: None,
            };

            let prepared = prepare_compaction_request(
                &active,
                PrepareCompactionRequestInput {
                    session_id: "cache-aligned-session",
                    session_name: "cache aligned",
                    messages: &messages,
                    // Residual tail: messages[2..] survives the compaction.
                    split_idx: 2,
                    measured_output_tokens_reserve: 0,
                    parent_request: Some(parent),
                    compact_context_record: None,
                    started_at_ms: 1,
                    resume_completion_after_compact: true,
                    recovery_phase: CompactionRecoveryPhase::CacheAligned,
                    retry_attempt: 0,
                },
            )
            .await
            .expect("prepare should succeed")
            .expect("payload should produce a prepared request");

            let compact = &prepared.compact_event.messages;
            assert!(
                compact
                    .iter()
                    .all(|message| !prepare_test_text(message).contains("VOLATILE-SC-MARKER")),
                "{provider}: no volatile session-context text may enter the payload"
            );
            let frozen_positions: Vec<usize> = compact
                .iter()
                .enumerate()
                .filter(|(_, message)| prepare_test_text(message).contains("FROZEN-BLOCK-TEXT"))
                .map(|(index, _)| index)
                .collect();
            if provider_uses_synthetic_session_context(provider) {
                assert_eq!(
                    frozen_positions.len(),
                    1,
                    "{provider}: exactly one frozen block in the payload"
                );
                let idx = frozen_positions[0];
                assert_eq!(
                    compact[idx + 1].id,
                    "a1",
                    "{provider}: the frozen block sits right before its anchor"
                );
                let expected =
                    frozen_session_context_block_message("cache-aligned-session", &block);
                assert_eq!(
                    compact[idx].id, expected.id,
                    "{provider}: the block keeps its frozen id"
                );
                assert_eq!(
                    prepare_test_text(&compact[idx]),
                    prepare_test_text(&expected),
                    "{provider}: the block text is byte-identical to the normal request's"
                );
            } else {
                assert!(
                    frozen_positions.is_empty(),
                    "{provider}: non-synthetic providers keep a block-free payload"
                );
            }
            assert!(compact.last().unwrap().is_compaction_overlay_message());
            assert_eq!(prepared.compact_event.to_id, "a1");
        }
    }
}
