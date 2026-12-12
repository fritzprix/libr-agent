use super::settings::{FallbackModel, HTTP_STATUS_CONTEXT_KEY};
use crate::agent::events::AgentEvent;
use crate::agent::llm::types::{AgentRuntimeError, CompactRequest, CompletionRequest};
use crate::agent::session_manager::CompactStreamMeta;
use crate::agent::AgentSessionManager;
use crate::models::chat::Message;
use llm_client::StreamDelta;
use std::sync::Arc;

/// The event that carries `delta` of the call answering `request`.
pub(super) fn stream_delta_event(request: &CompletionRequest, delta: StreamDelta) -> AgentEvent {
    AgentEvent::LlmStreamDelta {
        session_id: request.session_id.clone(),
        response_message_id: request.response_message_id.clone(),
        provider: request.provider.clone(),
        max_tokens: request.max_tokens,
        delta,
    }
}

/// The event that withdraws the live message of `request` (#3089).
///
/// Emitted when the executor throws away an attempt it already streamed
/// (the Gemini malformed-function-call retry) and will answer again under
/// the same response message id.
pub(super) fn stream_reset_event(request: &CompletionRequest) -> AgentEvent {
    AgentEvent::LlmStreamReset {
        session_id: request.session_id.clone(),
        response_message_id: request.response_message_id.clone(),
    }
}

/// The notice that the primary model failed and the fallback is being tried (#2961).
///
/// `status_code` is the HTTP status `runtime_error` stashed in the primary
/// error's context; `None` for failures that never reached an HTTP response.
/// `error_message` is the raw server error the user can expand in the chat.
pub(super) fn fallback_notice_event(
    request: &CompletionRequest,
    primary_error: &AgentRuntimeError,
    fallback: &FallbackModel,
) -> AgentEvent {
    let status_code = primary_error
        .details
        .as_ref()
        .and_then(|details| details.context.as_ref())
        .and_then(|context| context.get(HTTP_STATUS_CONTEXT_KEY))
        .and_then(|status| status.as_u64().and_then(|value| u16::try_from(value).ok()));
    AgentEvent::LlmFallbackNotice {
        session_id: request.session_id.clone(),
        status_code,
        fallback_provider: fallback.provider.clone(),
        fallback_model: fallback.model.clone(),
        error_message: primary_error.display_message.clone(),
    }
}

/// The notice that a provider rejected the effort level and a retry with a
/// lower level or none succeeded (#3256, #3275). `fallback` carries the level
/// that was sent and the level the retry applied.
pub(super) fn effort_omitted_event(
    request: &CompletionRequest,
    fallback: &llm_client::EffortFallback,
) -> AgentEvent {
    AgentEvent::LlmEffortOmitted {
        session_id: request.session_id.clone(),
        effort: fallback.sent.clone(),
        applied: fallback.applied.clone(),
    }
}

/// The notice that a failed call is retried on its own after a wait (#3398).
///
/// `notice` carries the 1-based `attempt` and the policy's `max_retries`.
/// The UI shows a neutral "reconnecting" line while the retries run.
pub(super) fn retrying_event(
    request: &CompletionRequest,
    notice: llm_client::RetryNotice,
) -> AgentEvent {
    AgentEvent::LlmRetrying {
        session_id: request.session_id.clone(),
        attempt: notice.attempt,
        max_retries: notice.max_retries,
    }
}

/// Where an executor result is delivered: the session manager in the app.
///
/// A trait so a test can deliver through the real session handlers without a
/// full Tauri runtime, which cannot be cloned for a mock window in tests.
#[async_trait::async_trait]
pub trait ResponseSink: Send + Sync {
    /// One live piece of the running call, as an [`AgentEvent::LlmStreamDelta`].
    ///
    /// Sync and best effort: a lost delta only makes the live view lag, because
    /// the final message still arrives through [`Self::llm_response`]. The
    /// default drops it, for a target that has no live view.
    fn llm_stream_delta(&self, _event: AgentEvent) {}

    /// The streamed attempt was thrown away and will be answered again
    /// under the same response message id (#3089).
    ///
    /// Sync and best effort like [`Self::llm_stream_delta`]: a missed reset
    /// only leaves the discarded text on screen until the final message
    /// replaces it.
    fn llm_stream_reset(&self, _event: AgentEvent) {}

    /// The primary model failed and the fallback model is being tried (#2961).
    ///
    /// Sync and best effort like [`Self::llm_stream_delta`]: a lost notice only
    /// hides the explanation; the fallback answer still arrives.
    fn llm_fallback_notice(&self, _event: AgentEvent) {}

    /// A provider rejected the effort level and the retry without it succeeded
    /// (#3256). Best effort like the other notices: a lost notice only hides
    /// the toast; the answer arrives with the model default.
    fn llm_effort_omitted(&self, _event: AgentEvent) {}

    /// A failed call is being retried on its own and waits before the retry
    /// (#3398). Best effort like the other notices: a lost notice only hides
    /// the "reconnecting" line; the answer still arrives.
    fn llm_retrying(&self, _event: AgentEvent) {}

    async fn llm_response(&self, session_id: String, message: Message) -> Result<(), String>;
    async fn llm_error(&self, session_id: String, error: AgentRuntimeError) -> Result<(), String>;
    async fn compact_response(
        &self,
        session_id: &str,
        request: &CompactRequest,
        summary: String,
        meta: CompactStreamMeta,
    ) -> Result<(), String>;
    async fn compact_error(
        &self,
        session_id: String,
        error: AgentRuntimeError,
    ) -> Result<(), String>;
}

#[async_trait::async_trait]
impl ResponseSink for AgentSessionManager {
    fn llm_stream_delta(&self, event: AgentEvent) {
        let dispatcher = self.event_dispatcher();
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::debug!("Rust LLM executor: could not emit a stream delta: {error}");
        }
    }

    fn llm_stream_reset(&self, event: AgentEvent) {
        let dispatcher = self.event_dispatcher();
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::debug!("Rust LLM executor: could not emit a stream reset: {error}");
        }
    }

    fn llm_fallback_notice(&self, event: AgentEvent) {
        let dispatcher = self.event_dispatcher();
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::debug!("Rust LLM executor: could not emit the fallback notice: {error}");
        }
    }

    fn llm_effort_omitted(&self, event: AgentEvent) {
        let dispatcher = self.event_dispatcher();
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::debug!("Rust LLM executor: could not emit the effort-omitted notice: {error}");
        }
    }

    fn llm_retrying(&self, event: AgentEvent) {
        let dispatcher = self.event_dispatcher();
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::debug!("Rust LLM executor: could not emit the retrying notice: {error}");
        }
    }

    async fn llm_response(&self, session_id: String, message: Message) -> Result<(), String> {
        self.handle_llm_response(session_id, message).await
    }

    async fn llm_error(&self, session_id: String, error: AgentRuntimeError) -> Result<(), String> {
        self.handle_llm_error(session_id, error).await
    }

    async fn compact_response(
        &self,
        session_id: &str,
        request: &CompactRequest,
        summary: String,
        meta: CompactStreamMeta,
    ) -> Result<(), String> {
        self.handle_compact_response(
            session_id,
            request.to_id.clone(),
            request.compacted_delta_count,
            summary,
            Some(meta),
        )
        .await
        .map(|_| ())
    }

    async fn compact_error(
        &self,
        session_id: String,
        error: AgentRuntimeError,
    ) -> Result<(), String> {
        self.handle_compact_error(session_id, error, None).await
    }
}

/// The process-wide session manager, as a delivery target (#3345).
pub(crate) fn channel_manager_sink() -> Option<Arc<dyn ResponseSink>> {
    crate::state::try_get_channel_dispatch_agent()
        .map(|manager| Arc::new(manager.clone_for_task()) as Arc<dyn ResponseSink>)
}
