use crate::agent::llm::types::{
    AgentRuntimeError, CompactStateEvent, CompactStatePhase, CompletionCancelRequest,
};
use crate::agent::runtime_state::SessionRuntimeState;
use crate::models::chat::Message;
use crate::models::pending::PendingQueueItem;
use crate::repositories::SessionStatus;
use serde::{Deserialize, Serialize};

/// Initialization step status
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InitializationStatus {
    Running,
    Complete,
    Error,
}

/// Reason why a workflow completed.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WorkflowCompletionReason {
    Natural,
    RecurringStop,
    /// Soft cancel: leave the session paused so the user can resume.
    Cancelled,
    /// Hard stop / terminate: session returns to idle (no resume stack).
    Terminated,
    /// A hook (`continue: false`) stopped the turn; `WorkflowCompleted.stop_reason`
    /// carries the user-visible reason (#3004 G3.1).
    HookStopped,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PreflightTokenMetrics {
    pub conservative_prompt_tokens: usize,
    pub prompt_anchored_total_tokens: usize,
    pub safe_input_token_limit: usize,
    pub measured_output_tokens_reserve: usize,
    pub effective_input_budget: usize,
    pub total_budget_tokens: usize,
    pub system_prompt_tokens: usize,
    pub tools_tokens: usize,
    pub selected_message_count: usize,
    pub compact_summary_injected: bool,
    pub preserved_calibration_ratio: Option<f64>,
}

/// Events emitted from Rust Agent runtime to TypeScript Frontend
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentEvent {
    /// Workflow started for a session
    #[serde(rename_all = "camelCase")]
    WorkflowStarted { session_id: String },

    /// Workflow completed successfully
    #[serde(rename_all = "camelCase")]
    WorkflowCompleted {
        session_id: String,
        reason: WorkflowCompletionReason,
        /// Human-readable reason to display when a hook stopped the turn
        /// (`reason == HookStopped`); `None` for every other completion (#3004 G3.1).
        stop_reason: Option<String>,
    },

    /// A hook stopped the current turn while a queued prompt is continuing the
    /// session (#3004 G1.2): delivers `stop_reason` to the UI without
    /// end-of-turn completion semantics so the session stays `busy`.
    #[serde(rename_all = "camelCase")]
    HookStoppedNotice {
        session_id: String,
        stop_reason: String,
    },

    /// Workflow encountered an error
    #[serde(rename_all = "camelCase")]
    WorkflowError {
        session_id: String,
        error: AgentRuntimeError,
    },

    /// Session status changed
    #[serde(rename_all = "camelCase")]
    StatusChanged {
        session_id: String,
        status: SessionStatus,
        /// Stored reason for the new status; `None` when the status has no reason.
        status_reason: Option<String>,
    },

    /// A Busy session's LLM-turn guard started or ended waiting for an active
    /// concurrency slot (#3435). Display state only: the stored status stays
    /// `busy`, and the UI derives its queued visuals from this flag.
    #[serde(rename_all = "camelCase")]
    WaitingForSlot {
        session_id: String,
        waiting_for_slot: bool,
    },

    /// Message added to session (includes full message for immediate UI update)
    #[serde(rename_all = "camelCase")]
    MessageAdded {
        session_id: String,
        message: Box<Message>,
    },

    /// Messages removed from session transcript (e.g. regenerate last turn)
    #[serde(rename_all = "camelCase")]
    MessagesRemoved {
        session_id: String,
        message_ids: Vec<String>,
    },

    /// Tool execution started
    #[serde(rename_all = "camelCase")]
    ToolExecutionStarted {
        session_id: String,
        tool_name: String,
    },

    /// Tool execution blocked waiting for user approval
    #[serde(rename_all = "camelCase")]
    ToolExecutionRequiresApproval {
        session_id: String,
        tool_call_id: String,
        tool_name: String,
        arguments: String,
        approval_kind: crate::agent::state::PendingApprovalKind,
        request_id: Option<String>,
        description: Option<String>,
        input_preview: Option<String>,
    },

    /// Remote-channel-friendly permission relay request emitted for external bridges
    #[serde(rename_all = "camelCase")]
    ChannelPermissionRequest {
        session_id: String,
        request_id: String,
        tool_call_id: String,
        tool_name: String,
        approval_kind: crate::agent::state::PendingApprovalKind,
        description: String,
        input_preview: String,
    },

    /// Pending approval resolved by either the local UI or a remote channel bridge
    #[serde(rename_all = "camelCase")]
    ToolExecutionApprovalResolved {
        session_id: String,
        tool_call_id: String,
        approved: bool,
    },

    /// Tool execution completed
    #[serde(rename_all = "camelCase")]
    ToolExecutionCompleted {
        session_id: String,
        tool_name: String,
        success: bool,
    },

    /// Session initialization step update
    #[serde(rename_all = "camelCase")]
    InitializationStep {
        session_id: String,
        step: String,
        status: InitializationStatus,
    },

    /// Structured runtime-state update for session initialization/readiness.
    #[serde(rename_all = "camelCase")]
    SessionRuntimeStateUpdated {
        session_id: String,
        runtime_state: SessionRuntimeState,
    },

    /// Backend-owned preflight token estimate used to decide compaction.
    #[serde(rename_all = "camelCase")]
    PreflightTokenMetricsUpdated {
        session_id: String,
        metrics: PreflightTokenMetrics,
    },

    /// A `secret` or `question` prompt is waiting for the local user (#2543).
    ///
    /// The payload never carries a secret value: only the variable name and the
    /// label. The answer returns through the backend channel, not this event.
    #[serde(rename_all = "camelCase")]
    UserPromptRequested {
        session_id: String,
        request_id: String,
        /// Tagged with `kind`, so the dialog switches on `payload.kind` alone.
        payload: crate::agent::state::UserPromptPayload,
    },

    /// A user prompt was answered, cancelled, timed out, or dropped by Stop.
    #[serde(rename_all = "camelCase")]
    UserPromptResolved {
        session_id: String,
        request_id: String,
        /// `answered` | `cancelled` | `timeout` | `restart`
        outcome: String,
    },

    /// Resource updated (assistants, MCP servers, playbooks, etc.)
    /// Emitted when builtin tools modify global resources
    #[serde(rename_all = "camelCase")]
    ResourceUpdated {
        /// Type of resource: "assistant" | "mcpServer" | "playbook"
        resource_type: String,
        /// Action performed: "create" | "update" | "delete"
        action: String,
        /// Optional resource identifier
        resource_id: Option<String>,
    },

    /// Loop-prevention circuit breaker fired (soft recovery, escalate, or hard break).
    #[serde(rename_all = "camelCase")]
    CircuitBreakerTriggered {
        session_id: String,
        tool_name: String,
        count: usize,
        /// `hardBreak` | `softRecovery` | `errorEscalate` | `repeatedBatch` | `duplicateInBatch`
        action: String,
    },

    /// Waiting user prompts that are not yet part of the active turn.
    /// Each item carries its waiting tier (#3804).
    #[serde(rename_all = "camelCase")]
    PendingQueueUpdated {
        session_id: String,
        messages: Vec<PendingQueueItem>,
    },

    /// A live piece of a turn the Rust LLM executor is answering (#2786).
    ///
    /// Deltas arrive in stream order while the call runs; the final message
    /// still comes through `MessageAdded` once the call ends, so a listener may
    /// drop deltas it cannot use. Carries no UI fields: a TUI reads the same
    /// event. `provider` and `max_tokens` (the request's own value, if any)
    /// let a listener apply the loop and output-budget checks.
    #[serde(rename_all = "camelCase")]
    LlmStreamDelta {
        session_id: String,
        response_message_id: String,
        provider: String,
        max_tokens: Option<u32>,
        delta: llm_client::StreamDelta,
    },

    /// A completion fell back from the primary model to the fallback model (#2961).
    ///
    /// Emitted right before the fallback attempt so the chat can show the user
    /// that the primary server rejected the request. `status_code` is the HTTP
    /// status when the provider sent one; `error_message` is the raw server
    /// error, shown in an expandable detail.
    #[serde(rename_all = "camelCase")]
    LlmFallbackNotice {
        session_id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        status_code: Option<u16>,
        fallback_provider: String,
        fallback_model: String,
        error_message: String,
    },

    /// A provider rejected the reasoning effort level and a retry succeeded
    /// (#3256, #3275). The result is now remembered for this server, model,
    /// and effort for the rest of the process. `effort` is the level that was
    /// sent; `applied` is the level the retry sent, or `None` when the retry
    /// dropped the parameter and the server answered with its model default.
    #[serde(rename_all = "camelCase")]
    LlmEffortOmitted {
        session_id: String,
        effort: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        applied: Option<String>,
    },

    /// A failed call is being retried on its own and waits before the retry
    /// (#3398). `attempt` is 1-based; `max_retries` is the retry count the
    /// policy allows. The UI shows a neutral "reconnecting" line while the
    /// retries run and clears it when the answer starts or the turn ends.
    #[serde(rename_all = "camelCase")]
    LlmRetrying {
        session_id: String,
        attempt: u32,
        max_retries: u32,
    },

    /// The Rust LLM executor threw away the attempt it was streaming and
    /// will answer again under the same `responseMessageId` (#3089).
    ///
    /// The Gemini malformed-function-call retry streams a first attempt whose
    /// text must not linger in the chat: listeners drop the live message of
    /// that id; a later delta starts a fresh live message.
    #[serde(rename_all = "camelCase")]
    LlmStreamReset {
        session_id: String,
        response_message_id: String,
    },

    /// A Rust-routed completion was aborted (workflow cancel/terminate) or
    /// dropped for a recovery retry (#2788).
    ///
    /// Replaces the WebView-era `llm:completion-cancel` channel: listeners
    /// drop the live streaming message of `response_message_id`, and the GUI
    /// shows its recovery notice only when `will_retry` is true (a final
    /// failure is explained by the error bubble instead).
    #[serde(rename_all = "camelCase")]
    LlmStreamCancelled {
        session_id: String,
        response_message_id: String,
        reason: String,
        will_retry: bool,
    },
}

pub trait AgentEventDispatcher: Send + Sync {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String>;
    fn emit_compact_state(&self, event: CompactStateEvent) -> Result<(), String>;
    fn emit_completion_cancel(&self, request: CompletionCancelRequest) -> Result<(), String>;

    /// Compact started for one session. Built on [`Self::emit_compact_state`] so an
    /// implementation names its transport once and the phase shape stays in one place
    /// (#2772: the compact-event family reaches the runtime through this trait only).
    fn emit_compact_started(
        &self,
        session_id: String,
        session_name: Option<String>,
        awaiting_compact: bool,
    ) -> Result<(), String> {
        self.emit_compact_state(CompactStateEvent {
            session_id,
            session_name,
            compacting: true,
            awaiting_compact,
            phase: CompactStatePhase::Started,
            error: None,
            recovering: false,
        })
    }

    /// Compact left the started phase. Same reasoning as
    /// [`Self::emit_compact_started`].
    fn emit_compact_finished(
        &self,
        session_id: String,
        session_name: Option<String>,
        phase: CompactStatePhase,
        error: Option<String>,
    ) -> Result<(), String> {
        self.emit_compact_state(CompactStateEvent {
            session_id,
            session_name,
            compacting: false,
            awaiting_compact: false,
            phase,
            error,
            // Trait helpers never advance a recovery step (#3400); the ladder
            // emits its own event with `recovering: true`.
            recovering: false,
        })
    }
}

pub(crate) fn summarize_agent_event(event: &AgentEvent) -> String {
    match event {
        AgentEvent::WorkflowStarted { session_id } => {
            format!("WorkflowStarted(session={session_id})")
        }
        AgentEvent::WorkflowCompleted {
            session_id,
            reason,
            ..
        } => {
            format!("WorkflowCompleted(session={session_id}, reason={reason:?})")
        }
        AgentEvent::HookStoppedNotice { session_id, .. } => {
            format!("HookStoppedNotice(session={session_id})")
        }
        AgentEvent::WorkflowError { session_id, .. } => {
            format!("WorkflowError(session={session_id})")
        }
        AgentEvent::StatusChanged {
            session_id, status, ..
        } => {
            format!("StatusChanged(session={session_id}, status={status:?})")
        }
        AgentEvent::WaitingForSlot {
            session_id,
            waiting_for_slot,
        } => format!(
            "WaitingForSlot(session={session_id}, waiting={waiting_for_slot})"
        ),
        AgentEvent::MessageAdded { session_id, message } => {
            let media_items = message
                .content
                .iter()
                .filter(|item| matches!(item, crate::mcp::types::MCPContent::Image { .. } | crate::mcp::types::MCPContent::Audio { .. }))
                .count();
            format!(
                "MessageAdded(session={}, message={}, role={}, content_items={}, media_items={})",
                session_id,
                message.id,
                message.role,
                message.content.len(),
                media_items
            )
        }
        AgentEvent::MessagesRemoved {
            session_id,
            message_ids,
        } => format!(
            "MessagesRemoved(session={}, count={})",
            session_id,
            message_ids.len()
        ),
        AgentEvent::ToolExecutionStarted {
            session_id,
            tool_name,
        } => format!("ToolExecutionStarted(session={session_id}, tool={tool_name})"),
        AgentEvent::ToolExecutionRequiresApproval {
            session_id,
            tool_call_id,
            tool_name,
            ..
        } => format!(
            "ToolExecutionRequiresApproval(session={session_id}, tool_call_id={tool_call_id}, tool={tool_name})"
        ),
        AgentEvent::ChannelPermissionRequest {
            session_id,
            request_id,
            tool_call_id,
            tool_name,
            ..
        } => format!(
            "ChannelPermissionRequest(session={session_id}, request_id={request_id}, tool_call_id={tool_call_id}, tool={tool_name})"
        ),
        AgentEvent::ToolExecutionApprovalResolved {
            session_id,
            tool_call_id,
            approved,
        } => format!(
            "ToolExecutionApprovalResolved(session={session_id}, tool_call_id={tool_call_id}, approved={approved})"
        ),
        AgentEvent::ToolExecutionCompleted {
            session_id,
            tool_name,
            success,
        } => format!(
            "ToolExecutionCompleted(session={session_id}, tool={tool_name}, success={success})"
        ),
        AgentEvent::InitializationStep {
            session_id,
            step,
            status,
        } => format!("InitializationStep(session={session_id}, step={step}, status={status:?})"),
        AgentEvent::SessionRuntimeStateUpdated {
            session_id,
            runtime_state,
        } => format!(
            "SessionRuntimeStateUpdated(session={session_id}, sequence={}, phase={:?}, proxy_mode={:?})",
            runtime_state.sequence, runtime_state.phase, runtime_state.proxy.mode
        ),
        AgentEvent::PreflightTokenMetricsUpdated {
            session_id,
            metrics,
        } => format!(
            "PreflightTokenMetricsUpdated(session={session_id}, conservative_prompt_tokens={}, prompt_anchored_total_tokens={}, measured_output_tokens_reserve={}, total_budget_tokens={}, effective_input_budget={}, safe_input_token_limit={})",
            metrics.conservative_prompt_tokens,
            metrics.prompt_anchored_total_tokens,
            metrics.measured_output_tokens_reserve,
            metrics.total_budget_tokens,
            metrics.effective_input_budget,
            metrics.safe_input_token_limit
        ),
        AgentEvent::UserPromptRequested {
            session_id,
            request_id,
            payload,
        } => format!(
            "UserPromptRequested(session={session_id}, request_id={request_id}, {})",
            payload.describe()
        ),
        AgentEvent::UserPromptResolved {
            session_id,
            request_id,
            outcome,
        } => format!(
            "UserPromptResolved(session={session_id}, request_id={request_id}, outcome={outcome})"
        ),
        AgentEvent::ResourceUpdated {
            resource_type,
            action,
            resource_id,
        } => format!(
            "ResourceUpdated(type={resource_type}, action={action}, resource_id={})",
            resource_id.as_deref().unwrap_or("-")
        ),
        AgentEvent::CircuitBreakerTriggered {
            session_id,
            tool_name,
            count,
            action,
        } => format!(
            "CircuitBreakerTriggered(session={session_id}, tool={tool_name}, count={count}, action={action})"
        ),
        AgentEvent::PendingQueueUpdated {
            session_id,
            messages,
        } => format!(
            "PendingQueueUpdated(session={session_id}, count={})",
            messages.len()
        ),
        AgentEvent::LlmStreamDelta {
            session_id,
            response_message_id,
            ..
        } => format!("LlmStreamDelta(session={session_id}, response={response_message_id})"),
        AgentEvent::LlmFallbackNotice {
            session_id,
            status_code,
            fallback_model,
            ..
        } => format!(
            "LlmFallbackNotice(session={session_id}, status={}, fallback_model={fallback_model})",
            status_code
                .map(|status| status.to_string())
                .unwrap_or_else(|| "-".to_string())
        ),
        AgentEvent::LlmEffortOmitted {
            session_id,
            effort,
            applied,
        } => {
            format!(
                "LlmEffortOmitted(session={session_id}, effort={effort}, applied={applied:?})"
            )
        }
        AgentEvent::LlmRetrying {
            session_id,
            attempt,
            max_retries,
        } => format!("LlmRetrying(session={session_id}, attempt={attempt}/{max_retries})"),
        AgentEvent::LlmStreamReset {
            session_id,
            response_message_id,
        } => format!("LlmStreamReset(session={session_id}, response={response_message_id})"),
        AgentEvent::LlmStreamCancelled {
            session_id,
            response_message_id,
            ..
        } => format!(
            "LlmStreamCancelled(session={session_id}, response={response_message_id})"
        ),
    }
}

/// Emit a resource update event through the global event dispatcher (#3345).
///
/// This is a shorthand for emitting `ResourceUpdated` events from builtin tools
/// and services. Falls back silently if no dispatcher is registered (e.g., during tests).
pub fn emit_resource_updated(resource_type: &str, action: &str, resource_id: Option<String>) {
    if let Some(dispatcher) = crate::state::try_get_event_dispatcher() {
        let event = AgentEvent::ResourceUpdated {
            resource_type: resource_type.to_string(),
            action: action.to_string(),
            resource_id,
        };

        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::warn!("Failed to emit resource update event: {}", error);
        }
    } else {
        log::debug!(
            "EventDispatcher not available, skipping resource update event (resource_type: {}, action: {})",
            resource_type,
            action
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Records what the trait's default methods build, so the compact phase shape
    /// is pinned without a Tauri handle (#2772).
    #[derive(Default)]
    struct RecordingDispatcher {
        states: Mutex<Vec<CompactStateEvent>>,
    }

    impl AgentEventDispatcher for RecordingDispatcher {
        fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
            Ok(())
        }

        fn emit_compact_state(&self, event: CompactStateEvent) -> Result<(), String> {
            self.states.lock().unwrap().push(event);
            Ok(())
        }

        fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
            Ok(())
        }
    }

    fn recorded(dispatcher: &RecordingDispatcher) -> Vec<CompactStateEvent> {
        dispatcher.states.lock().unwrap().clone()
    }

    #[test]
    fn compact_started_default_builds_started_state() {
        let dispatcher = RecordingDispatcher::default();
        dispatcher
            .emit_compact_started("s-1".to_string(), Some("Chat".to_string()), true)
            .unwrap();

        let states = recorded(&dispatcher);
        assert_eq!(states.len(), 1);
        let state = &states[0];
        assert_eq!(state.session_id, "s-1");
        assert_eq!(state.session_name.as_deref(), Some("Chat"));
        assert!(state.compacting, "started must keep the compacting flag on");
        assert!(state.awaiting_compact);
        assert!(matches!(state.phase, CompactStatePhase::Started));
        assert_eq!(state.error, None);
    }

    #[test]
    fn compact_finished_default_clears_compacting_and_keeps_phase_and_error() {
        let dispatcher = RecordingDispatcher::default();
        dispatcher
            .emit_compact_finished(
                "s-2".to_string(),
                None,
                CompactStatePhase::Failed,
                Some("boom".to_string()),
            )
            .unwrap();

        let states = recorded(&dispatcher);
        assert_eq!(states.len(), 1);
        let state = &states[0];
        assert_eq!(state.session_id, "s-2");
        assert!(!state.compacting, "finished must clear the compacting flag");
        assert!(!state.awaiting_compact);
        assert!(matches!(state.phase, CompactStatePhase::Failed));
        assert_eq!(state.error.as_deref(), Some("boom"));
    }
}
