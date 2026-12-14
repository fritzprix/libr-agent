use crate::models::chat::Message;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AgentRuntimeErrorType {
    McpError,
    ToolExecutionError,
    AiServiceError,
    NetworkError,
    ValidationError,
    RateLimitError,
    MalformedFunctionCall,
    JsonParsingError,
    AuthenticationError,
    ContextLimitError,
    EmptySelectionError,
}

/// What kind of fix an LLM error needs (#3394). The UI groups errors by this
/// class instead of by provider detail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentRuntimeErrorClass {
    /// The user can fix it: credentials, a used-up spending cap, or a prompt
    /// that does not fit.
    UserFixable,
    /// Waiting and sending again may help: a rate limit or a network failure.
    Transient,
    /// The server failed: a 5xx answer, a timeout, or no answer at all.
    ServerFault,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuntimeErrorDetails {
    pub original_error: Value,
    pub error_code: Option<String>,
    pub timestamp: String,
    pub context: Option<serde_json::Map<String, Value>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRuntimeError {
    #[serde(rename = "type")]
    pub error_type: AgentRuntimeErrorType,
    pub display_message: String,
    pub recoverable: bool,
    /// What kind of fix the error needs (#3394). `None` for errors that are
    /// not LLM errors, and for messages persisted before the class existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_class: Option<AgentRuntimeErrorClass>,
    pub details: Option<AgentRuntimeErrorDetails>,
}

/// Stored form of the error that ended a session turn (#3399). Only the
/// fields the UI needs to rebuild the localized guide: never `display_message`
/// or `original_error`, so provider raw text is never persisted.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLastError {
    pub error_type: AgentRuntimeErrorType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_class: Option<AgentRuntimeErrorClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub recoverable: bool,
}

impl AgentRuntimeError {
    /// Copy the four guide-relevant fields into the stored summary (#3399).
    pub fn to_last_error(&self) -> SessionLastError {
        SessionLastError {
            error_type: self.error_type.clone(),
            error_class: self.error_class,
            error_code: self
                .details
                .as_ref()
                .and_then(|details| details.error_code.clone()),
            recoverable: self.recoverable,
        }
    }
}

impl AgentRuntimeError {
    fn ensure_details(&mut self) -> &mut AgentRuntimeErrorDetails {
        let display_message = self.display_message.clone();
        self.details
            .get_or_insert_with(|| AgentRuntimeErrorDetails {
                original_error: json!(display_message),
                error_code: None,
                timestamp: chrono::Utc::now().to_rfc3339(),
                context: None,
            })
    }

    pub fn new(error_type: AgentRuntimeErrorType, display_message: impl Into<String>) -> Self {
        Self {
            error_type,
            display_message: display_message.into(),
            recoverable: true,
            error_class: None,
            details: None,
        }
    }

    pub fn with_code(mut self, error_code: impl Into<String>) -> Self {
        let details = self.ensure_details();
        details.error_code = Some(error_code.into());
        self
    }

    pub fn with_class(mut self, error_class: AgentRuntimeErrorClass) -> Self {
        self.error_class = Some(error_class);
        self
    }

    pub fn with_recoverable(mut self, recoverable: bool) -> Self {
        self.recoverable = recoverable;
        self
    }

    pub fn with_original_error(mut self, original_error: impl Into<Value>) -> Self {
        let details = self.ensure_details();
        details.original_error = original_error.into();
        self
    }

    pub fn with_context(mut self, context: serde_json::Map<String, Value>) -> Self {
        let details = self.ensure_details();
        details.context = Some(context);
        self
    }
}

impl std::fmt::Display for AgentRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.display_message)
    }
}

impl From<String> for AgentRuntimeError {
    fn from(value: String) -> Self {
        AgentRuntimeError::new(AgentRuntimeErrorType::AiServiceError, value.clone())
            .with_original_error(json!(value))
            .with_code("GENERIC_WORKFLOW_ERROR")
    }
}

impl From<&str> for AgentRuntimeError {
    fn from(value: &str) -> Self {
        AgentRuntimeError::from(value.to_string())
    }
}

impl From<AgentRuntimeError> for String {
    fn from(value: AgentRuntimeError) -> Self {
        value.display_message
    }
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionRequest {
    pub session_id: String,
    pub response_message_id: String,
    pub messages: Vec<Message>,
    pub model: String,
    pub provider: String,
    /// Stable system prompt (sections 1–4 plus stable service-context blocks).
    /// Cacheable across turns within a session.
    pub system_prompt: Option<String>,
    pub max_tokens: Option<u32>,
    pub available_tools: Option<Vec<crate::mcp::types::MCPTool>>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum StreamingIssueKind {
    RepeatedThinkingLoop,
    RepeatedTextLoop,
    ReasoningBudgetExceeded,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamingIssueReport {
    pub session_id: String,
    pub response_message_id: String,
    pub issue_kind: StreamingIssueKind,
    pub observed_tail_chars: usize,
    pub pattern_length: usize,
    pub repetition_count: usize,
    /// Reasoning/output-budget only: the max output tokens in effect for the request.
    #[serde(default)]
    pub max_output_tokens: Option<usize>,
    /// Reasoning/output-budget only: where that value came from
    /// (`assistant`, `settings`, or `fallback`), resolved by the frontend.
    #[serde(default)]
    pub max_output_tokens_source: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletionCancelRequest {
    pub session_id: String,
    pub response_message_id: String,
    pub reason: String,
    /// True when Rust starts a fresh completion right after this cancel.
    /// False when the turn ends (user cancel, or recovery budget spent).
    pub will_retry: bool,
}

/// Prompt-layout inputs from the parent workflow request reused by Rust when it
/// reassembles the provider-facing compaction request layout.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactionParentRequest {
    pub model: String,
    pub provider: String,
    /// Stable system prompt (sections 1–4 plus stable service-context blocks).
    pub system_prompt: Option<String>,
    /// Per-turn volatile context retained only in Rust so compaction
    /// retries/replays can rebuild the final provider-facing request layout.
    /// This must never cross the IPC boundary back to the frontend.
    #[serde(skip_serializing)]
    pub session_context: Option<String>,
    pub available_tools: Option<Vec<crate::mcp::types::MCPTool>>,
}

/// Compaction request, answered by the Rust LLM executor in this process
/// (#3094, #2788). There is no WebView route and no `llm:compact-request` event.
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactRequest {
    pub session_id: String,
    /// Human-readable session name for toast display. Falls back to a short session ID prefix.
    pub session_name: String,
    /// Messages to summarize for the next compact summary.
    ///
    /// Initial compaction in a session:
    ///   [raw compactable prefix]
    ///
    /// Subsequent compactions:
    ///   [synthetic previous compact-summary anchor] + [raw message delta since last compaction]
    ///
    /// Rust appends the final compaction-instruction user turn before emitting the
    /// event so frontend submission reuses the exact same logical payload shape
    /// that Rust preflight already fitted.
    pub messages: Vec<Message>,
    pub to_id: String,
    /// Number of newly condensed messages represented by this compaction event.
    pub compacted_delta_count: usize,
    /// The frontend-visible parent workflow request layout to replay for
    /// cache-friendly compaction. Rust-only volatile state stays server-side.
    pub parent_request: Option<CompactionParentRequest>,
    /// When true, Rust is waiting for this compaction to complete before retrying
    /// the blocked LLM turn.
    pub resume_completion_after_compact: bool,
}

/// Event payload emitted as `llm:compact-state`.
/// Frontend uses this to block user input while compaction is in-flight.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CompactStatePhase {
    Started,
    Succeeded,
    Failed,
}

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactStateEvent {
    pub session_id: String,
    pub session_name: Option<String>,
    pub compacting: bool,
    pub awaiting_compact: bool,
    pub phase: CompactStatePhase,
    pub error: Option<String>,
    /// `true` means the app goes on with the next recovery step after this
    /// failure (#3400): the UI stays quiet for the step. `false` marks a
    /// final failure, which the UI reports once.
    pub recovering: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #3394: `errorClass` is camelCase in the JSON and absent when `None`,
    /// so non-LLM errors and messages persisted before the class existed keep
    /// their shape.
    #[test]
    fn the_error_class_is_camel_case_and_absent_when_none() {
        let error = AgentRuntimeError::new(AgentRuntimeErrorType::NetworkError, "boom");
        let json = serde_json::to_value(&error).expect("serializes");
        assert!(json.get("errorClass").is_none());

        for (class, expected) in [
            (AgentRuntimeErrorClass::UserFixable, "userFixable"),
            (AgentRuntimeErrorClass::Transient, "transient"),
            (AgentRuntimeErrorClass::ServerFault, "serverFault"),
        ] {
            let error = AgentRuntimeError::new(AgentRuntimeErrorType::NetworkError, "boom")
                .with_class(class);
            let json = serde_json::to_value(&error).expect("serializes");
            assert_eq!(json["errorClass"], json!(expected));
        }
    }
}
