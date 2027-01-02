use super::{
    new_user_prompt_slot, CompactionRuntimeState, PendingApprovalData, PendingEventManager,
    PendingToolExecution, UserPromptSlot,
};
use crate::agent::context::registry::ContextRegistry;
use crate::agent::llm::prompt::CachedPromptSnapshot;
use crate::agent::llm::request_layout::SessionContextEpochState;
use crate::agent::llm::types::CompactionParentRequest;
use crate::agent::poll_tracker::PollTracker;
use crate::models::chat::Message;
use crate::repositories::{CompactContextRecord, SessionMetadata};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;
use std::time::SystemTime;
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStatusTransition {
    ToStatus(crate::repositories::SessionStatus),
}

/// Represents an active agent session with its runtime state
#[derive(Debug)]
pub struct AgentSession {
    pub metadata: SessionMetadata,
    pub is_running: bool,
    /// True while this session's LLM request waits for a per-provider concurrency
    /// slot (#3435). In-memory display state only: never written to storage,
    /// and the stored status stays `Busy` so busy-dependent actions keep working.
    pub waiting_for_slot: bool,

    /// The per-provider LLM slot this `Busy` session holds across its tool ↔ LLM
    /// turns (#3538). Kept for the workflow so concurrent sessions cannot
    /// interleave and thrash the provider's prompt cache. Released when the
    /// session stops being `Busy` (`Idle` / `Error` / `Paused`), before a
    /// blocking wait that does not need provider capacity, and by
    /// [`AgentSession::clear`].
    pub provider_llm_permit: Option<crate::agent::concurrency::LlmRequestPermit>,
    pub status_transition: Arc<RwLock<Option<SessionStatusTransition>>>,
    pub transition_lock: Arc<Mutex<()>>,
    /// Cancellation token to abort running workflows
    pub cancellation_token: CancellationToken,

    /// Cancel-pending flag to block post-cancel recursion/re-entry
    pub cancel_pending: Arc<AtomicBool>,

    /// The workflow-execution id of the execution currently started on this
    /// session (#3131). Set from the id `begin_session_execution` returned
    /// when an explicit entry (start / resume / message inject) begins an
    /// execution; that execution's tool batches carry it to
    /// `call_tool_with_execution`, where a terminate (or a newer execution)
    /// invalidates it. Terminate never bumps this field — the stale execution
    /// keeps carrying its own dead id, which the manager rejects at dispatch.
    pub workflow_execution: Arc<AtomicU64>,

    /// State of current turn's tool execution
    pub pending_execution: Option<PendingToolExecution>,

    /// In-memory message cache (loaded once on init, updated in-place)
    /// Thread-safe: Arc allows shared ownership, RwLock allows concurrent reads
    pub messages: Arc<RwLock<Vec<Message>>>,

    /// Flag indicating if cache has been initialized from DB
    pub cache_initialized: Arc<AtomicBool>,

    /// Last DB sync timestamp (for debugging/monitoring)
    pub last_synced_at: Arc<RwLock<Option<SystemTime>>>,

    /// Counts Rust-owned recovery retries after non-productive thinking
    /// completions (streaming repeated-thinking loops or thinking-only turns)
    /// during a single workflow turn. Reset when a new workflow starts or the
    /// assistant produces meaningful progress.
    pub repeated_thinking_retry_count: Arc<RwLock<u32>>,

    /// Counts Rust-owned recovery retries after streaming repeated-text loops.
    /// Independent from `repeated_thinking_retry_count`.
    pub repeated_text_loop_retry_count: Arc<RwLock<u32>>,

    /// Counts Rust-owned recovery retries after client-side reasoning-budget
    /// aborts (thinking reached ~90% of max output tokens). Independent from
    /// repeated-thinking / text-loop counters. No prompt nudge is injected.
    pub reasoning_budget_retry_count: Arc<RwLock<u32>>,

    /// Counts recovery retries after a final turn that was only text-formatted
    /// tool-call markup (`<function=NAME>…</function>`) with no structured call.
    /// Reset to 0 when a turn completes normally.
    pub malformed_tool_markup_retry_count: Arc<RwLock<u32>>,

    /// Counts clean resamples after a reply whose tool-call arguments were not a
    /// valid JSON object (for example, cut off at the output-token limit).
    /// Reset to 0 when a reply has valid tool-call arguments.
    pub invalid_tool_args_retry_count: Arc<RwLock<u32>>,

    /// Pending events (messages, approvals, etc.) waiting for workflow processing
    pub pending_events: Arc<RwLock<PendingEventManager>>,

    /// Channels for pending tool execution approvals
    /// Maps tool_call_id to PendingApprovalData (which unblocks the workflow with a bool)
    pub pending_approvals: Arc<RwLock<HashMap<String, PendingApprovalData>>>,

    /// The one user prompt currently waiting for a local answer (#2543).
    ///
    /// A single slot, not a map, because a session may only have one prompt
    /// waiting at a time. Stop, terminate, and delete drop it, which closes the
    /// channel so the waiting caller ends at once.
    pub pending_user_prompt: UserPromptSlot,

    /// Context registry for read-only information providers
    pub context_registry: Arc<ContextRegistry>,

    /// Compact context for the session (SP17)
    pub compact_context: Arc<RwLock<Option<CompactContextRecord>>>,

    /// Transient runtime-only compaction orchestration state.
    pub compaction: CompactionRuntimeState,

    /// The ID generated for the next assistant message response.
    /// Shared with the frontend via CompletionRequest so streaming and persisted messages match.
    pub expected_response_id: Arc<RwLock<Option<String>>>,

    /// Frozen prompt snapshot (#3792): stable prefix, cacheable volatile
    /// fragment, and the provider tool array. In compaction mode it is reused
    /// byte-for-byte across LLM calls until cleared (compaction finish,
    /// `/clear`, resume, reload, `tool__selectTools`, model switch); window
    /// mode reuses the prefix by `source_key` fingerprint and rebuilds the
    /// rest live.
    pub cached_stable_prompt: Arc<RwLock<Option<CachedPromptSnapshot>>>,

    /// Exact prompt-layout fields from the latest emitted completion request.
    /// Reused by compaction so the summarization call preserves provider cache prefixes.
    pub last_completion_request: Arc<RwLock<Option<CompactionParentRequest>>>,

    /// Last raw input message ID included in the most recent emitted completion request.
    /// Used to persist provider-reported prompt tokens onto the correct checkpoint message.
    pub last_submitted_input_message_id: Arc<RwLock<Option<String>>>,

    /// Epoch-scoped session-context state for frozen-block injection (#3384).
    /// Ephemeral — not persisted to DB; None starts a new epoch.
    pub session_context_epoch: Arc<RwLock<Option<SessionContextEpochState>>>,

    /// Session-scoped resample attempt counter keyed by loop fingerprint
    /// (single-tool signature or batch fingerprint). Independent of DB history
    /// length so resample budget survives discarded assistant turns.
    pub tool_loop_resample_attempts: Arc<RwLock<HashMap<String, usize>>>,

    /// In-band poll snapshot trackers keyed by `{tool}:{resource_id}`.
    pub tool_poll_trackers: Arc<RwLock<HashMap<String, PollTracker>>>,

    /// Optional session-scoped override for context-management `maxInputContext`.
    /// When `Some(n)` with `n > 0`, compaction / orchestration use `n` instead of
    /// the global settings value. Runtime-only (not persisted).
    pub max_input_context_override: Option<usize>,

    /// Optional session-scoped override for the resolved agent config's
    /// `max_tokens` (maximum output tokens, #3342). When `Some(n)` with
    /// `n > 0`, every request built for this session uses `n` instead of the
    /// assistant's configured value. Runtime-only (not persisted).
    pub max_output_tokens_override: Option<u32>,
}

impl AgentSession {
    /// In-memory SSOT for approval policy. Persisted copy lives in the session repo.
    #[inline]
    pub fn execution_mode(&self) -> crate::execution_mode::ExecutionMode {
        self.metadata.execution_mode
    }

    /// Construct a new idle in-memory session shell for create / resume / recover.
    ///
    /// Field layout stays flat — do not wrap groups in `Arc` (prior Arc-grouping
    /// attempt was reverted).
    pub fn new(
        metadata: SessionMetadata,
        context_registry: Arc<ContextRegistry>,
        compact_context: Option<CompactContextRecord>,
    ) -> Self {
        Self {
            metadata,
            is_running: false,
            waiting_for_slot: false,
            provider_llm_permit: None,
            status_transition: Arc::new(RwLock::new(None)),
            transition_lock: Arc::new(Mutex::new(())),
            cancellation_token: CancellationToken::new(),
            cancel_pending: Arc::new(AtomicBool::new(false)),
            workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            pending_execution: None,
            messages: Arc::new(RwLock::new(Vec::new())),
            cache_initialized: Arc::new(AtomicBool::new(false)),
            last_synced_at: Arc::new(RwLock::new(None)),
            repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
            repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
            reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
            malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
            invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
            pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
            pending_approvals: Arc::new(RwLock::new(HashMap::new())),
            pending_user_prompt: new_user_prompt_slot(),
            context_registry,
            compact_context: Arc::new(RwLock::new(compact_context)),
            compaction: CompactionRuntimeState::new(),
            expected_response_id: Arc::new(RwLock::new(None)),
            cached_stable_prompt: Arc::new(RwLock::new(None)),
            last_completion_request: Arc::new(RwLock::new(None)),
            last_submitted_input_message_id: Arc::new(RwLock::new(None)),
            session_context_epoch: Arc::new(RwLock::new(None)),
            tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
            tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
            max_input_context_override: None,
            max_output_tokens_override: None,
        }
    }

    /// Clears the in-memory message cache, invalidates the cached system prompt,
    /// and resets transient tool approval/execution states.
    pub async fn clear(&mut self) {
        self.messages.write().await.clear();
        *self.cached_stable_prompt.write().await = None;
        self.pending_approvals.write().await.clear();
        self.pending_user_prompt.write().await.take();
        self.pending_execution = None;
        // A cleared session holds no workflow, so its provider slot and its
        // "queued" display flag must not outlive the reset (#3538).
        self.provider_llm_permit = None;
        self.waiting_for_slot = false;
        *self.compact_context.write().await = None;
        self.compaction.clear_runtime_state(true).await;
        self.compaction.clear_telemetry_events().await;
        self.pending_events.write().await.clear();
        *self.expected_response_id.write().await = None;
        *self.last_completion_request.write().await = None;
        *self.last_submitted_input_message_id.write().await = None;
        *self.session_context_epoch.write().await = None;
        self.tool_loop_resample_attempts.write().await.clear();
        self.tool_poll_trackers.write().await.clear();
    }
}

/// Ids of the active sessions currently waiting for an active concurrency slot
/// (#3435). Backs the `waitingForSlot` enrichment on the session-list and
/// open-session payloads; the flag itself lives only in memory.
pub async fn waiting_for_slot_ids(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
) -> HashSet<String> {
    active_sessions
        .read()
        .await
        .iter()
        .filter(|(_, session)| session.waiting_for_slot)
        .map(|(id, _)| id.clone())
        .collect()
}

/// Build a minimal [AgentSession] for unit tests (crate-wide, test builds only).
#[cfg(test)]
pub(crate) fn build_test_session(session_id: &str) -> AgentSession {
    use crate::repositories::SessionMetadata;
    use crate::repositories::SessionStatus;
    use std::sync::atomic::AtomicBool;
    use tokio_util::sync::CancellationToken;

    let now = chrono::Utc::now().timestamp_millis();
    AgentSession {
        metadata: SessionMetadata {
            id: session_id.to_string(),
            name: None,
            status: SessionStatus::Busy,
            model: "gpt-5.4".to_string(),
            provider: "openai".to_string(),
            assistant_id: None,
            parent_session_id: None,
            lineage_id: None,
            depth: None,
            max_depth: None,
            max_fanout: None,
            org_id: None,
            org_name: None,
            org_root_session_id: None,
            created_at: now,
            updated_at: now,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: crate::execution_mode::ExecutionMode::Normal,
            workspace_override: None,
            workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
        },
        is_running: true,
        waiting_for_slot: false,
        provider_llm_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(Vec::new())),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(None)),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
        pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: CompactionRuntimeState::new(),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        session_context_epoch: Arc::new(RwLock::new(None)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::state::{CompactionKind, CompactionPhase, PendingApprovalKind, PendingEvent};
    use crate::models::pending::PendingTier;
    use std::collections::HashSet;

    #[tokio::test]
    async fn test_agent_session_clear() {
        let mut session = build_test_session("test-sess");

        // 1. Populate some data
        session
            .messages
            .write()
            .await
            .push(Message::new_user_message(
                "test-sess".to_string(),
                "hello".to_string(),
                None,
                None,
            ));
        *session.cached_stable_prompt.write().await = Some(CachedPromptSnapshot {
            source_key: "test-key".to_string(),
            stable_prefix: "cached-prompt".to_string(),
            cacheable_context: None,
            tools: None,
        });
        *session.expected_response_id.write().await = Some("expected-id".to_string());
        *session.last_submitted_input_message_id.write().await = Some("input-id".to_string());
        *session.last_completion_request.write().await = Some(CompactionParentRequest {
            model: "test-model".to_string(),
            provider: "test-provider".to_string(),
            system_prompt: Some("system".to_string()),
            session_context: None,
            available_tools: None,
        });
        session.pending_approvals.write().await.insert(
            "call-1".to_string(),
            PendingApprovalData {
                sender: tokio::sync::oneshot::channel().0,
                tool_name: "test_tool".to_string(),
                arguments: "{}".to_string(),
                approval_kind: PendingApprovalKind::Standard,
                request_id: None,
                description: None,
                input_preview: None,
            },
        );
        session.pending_execution = Some(PendingToolExecution {
            message_id: "exec-1".to_string(),
            total_expected: 0,
            tool_names: HashMap::new(),
            expected_tool_call_ids: HashSet::new(),
            completed_tool_call_ids: HashSet::new(),
            deferred_history_append: Vec::new(),
        });
        *session.compact_context.write().await = Some(CompactContextRecord {
            id: "cc-1".to_string(),
            session_id: "test-sess".to_string(),
            to_id: "msg-1".to_string(),
            condensed_count: Some(5),
            summary: "summary".to_string(),
            created_at: 0,
        });
        session
            .pending_events
            .write()
            .await
            .add(PendingEvent::Message {
                id: "event-1".to_string(),
                tier: PendingTier::Idle,
            });

        // Run compaction active work (change phase to something non-Idle)
        session
            .compaction
            .try_begin(CompactionKind::Manual, Some("tail-1".to_string()), 12345)
            .await;
        assert!(session.compaction.snapshot().await.is_in_flight());

        // 2. Run clear
        session.clear().await;

        // 3. Assert cleared
        assert!(session.messages.read().await.is_empty());
        assert!(session.cached_stable_prompt.read().await.is_none());
        assert!(session.expected_response_id.read().await.is_none());
        assert!(session
            .last_submitted_input_message_id
            .read()
            .await
            .is_none());
        assert!(session.last_completion_request.read().await.is_none());
        assert!(session.pending_approvals.read().await.is_empty());
        assert!(session.pending_user_prompt.read().await.is_none());
        assert!(session.pending_execution.is_none());
        assert!(session.compact_context.read().await.is_none());
        assert!(!session.pending_events.read().await.has_pending());

        let snapshot = session.compaction.snapshot().await;
        assert!(matches!(snapshot.phase, CompactionPhase::Idle));
    }
}
