use crate::commands::messages_commands::MessageSlice;
use crate::models::chat::Message;
use crate::models::workspace_isolation::{DockerWorkspaceConfig, WorkspaceIsolationMode};
use crate::repositories::{SessionListCursor, SessionListPage, SessionMetadata};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Request to create a new agent session
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentSessionRequest {
    pub session_id: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub agent_config: crate::agent::AgentConfig,
    #[serde(default)]
    pub is_ephemeral: bool,
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub workspace_isolation: Option<WorkspaceIsolationMode>,
    pub docker_config: Option<DockerWorkspaceConfig>,
}

/// Request to create a new session and send the first message in one go
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentSessionWithMessageRequest {
    pub session_id: String,
    pub name: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub agent_config: crate::agent::AgentConfig,
    pub message: Message,
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub workspace_isolation: Option<WorkspaceIsolationMode>,
    pub docker_config: Option<DockerWorkspaceConfig>,
}

/// Request to send a user message to trigger workflow
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendUserMessageRequest {
    pub session_id: String,
    pub message: Message,
}

/// Request to inject messages. Workflow continuation is decided by backend
/// session state.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectMessagesRequest {
    pub session_id: String,
    pub messages: Vec<Message>,
}

fn default_ui_action_params() -> serde_json::Value {
    serde_json::json!({})
}

/// Request to execute a UI-triggered Tauri action through the backend-owned message path.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteUiTauriActionRequest {
    pub session_id: String,
    pub tool_name: String,
    #[serde(default = "default_ui_action_params")]
    pub params: serde_json::Value,
}

/// Request to inject a channel-originated message into a session.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectChannelMessageRequest {
    pub session_id: String,
    pub server_name: String,
    pub content: String,
    #[serde(default)]
    pub meta: HashMap<String, String>,
}

/// Request to inject a channel-originated message using automatic active-session routing.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectChannelMessageAutoRequest {
    pub server_name: String,
    pub content: String,
    #[serde(default)]
    pub meta: HashMap<String, String>,
}

/// Request to respond to a pending channel permission relay approval.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondChannelPermissionRequest {
    pub session_id: String,
    pub request_id: String,
    pub behavior: String,
}

/// Answer an open user prompt (#2543).
///
/// `value` carries the typed text for both kinds: the password for a `secret`,
/// the reply for a `question`. It is never logged or echoed back.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitUserPromptRequest {
    pub session_id: String,
    pub request_id: String,
    pub value: String,
}

impl std::fmt::Debug for SubmitUserPromptRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubmitUserPromptRequest")
            .field("session_id", &self.session_id)
            .field("request_id", &self.request_id)
            .field("value", &"<redacted>")
            .finish()
    }
}

/// Cancel an open user prompt without answering it (#2543).
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelUserPromptRequest {
    pub session_id: String,
    pub request_id: String,
}

/// Request to update session model/provider binding for a session
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAgentConfigRequest {
    pub session_id: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub assistant_id: Option<String>,
    pub recursive: Option<bool>,
}

/// Response for agent operations
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentResponse {
    pub success: bool,
    pub message: String,
    pub data: Option<serde_json::Value>,
}

/// Describes which scope was affected by a workflow cancel request.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CancelWorkflowOutcome {
    ProcessStopped,
    WorkflowPaused,
    NoActiveWork,
}

/// Result returned after handling a workflow cancel request.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelWorkflowResult {
    pub outcome: CancelWorkflowOutcome,
    pub stopped_resources: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOpenSessionResponse {
    pub session: SessionMetadata,
    pub messages: MessageSlice,
    #[serde(default)]
    pub pending_approvals: Vec<PendingApprovalSnapshot>,
    /// The prompt still waiting for this session, so a reload shows it again
    /// (#2543 requirement 7). Never carries a secret value.
    #[serde(default)]
    pub pending_user_prompt: Option<crate::agent::state::PendingUserPromptSummary>,
    /// True while the session waits for an active concurrency slot before its
    /// next LLM turn (#3435). Display state only; the stored status stays busy.
    #[serde(default)]
    pub waiting_for_slot: bool,
    #[serde(default)]
    pub runtime_state: crate::agent::runtime_state::SessionRuntimeState,
    /// Summary of the error that ended the last turn (#3399), so a reopened
    /// session rebuilds the same guide. Never carries provider raw text.
    #[serde(default)]
    pub last_error: Option<crate::agent::llm::types::SessionLastError>,
    /// Newest preflight token metrics for this session (#3526), so the status
    /// bar context gauge and its tooltip paint the last known usage on a
    /// session switch or an app restart instead of waiting for a new message.
    #[serde(default)]
    pub preflight_token_metrics: Option<crate::agent::events::PreflightTokenMetrics>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingApprovalSnapshot {
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments: String,
    pub approval_kind: crate::agent::state::PendingApprovalKind,
    #[serde(default)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_preview: Option<String>,
}

/// Tool execution result from frontend
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolExecutionResult {
    pub success: bool,
    pub content: String,
    pub mcp_content: Option<Vec<crate::mcp::types::MCPContent>>,
    pub structured_content: Option<serde_json::Value>,
    pub error: Option<String>,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellation: Option<ToolCancellation>,
    /// Wall-clock execution duration in milliseconds (call start → result).
    /// Recorded by the workflow executor for real tool executions only; used by
    /// the circuit breaker to classify long identical calls as waits (#2610).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_duration_ms: Option<u64>,
}

/// Describes why a tool result was cancelled.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolCancellation {
    pub cancelled_by: ToolCancellationSource,
}

impl ToolCancellation {
    pub fn user() -> Self {
        Self {
            cancelled_by: ToolCancellationSource::User,
        }
    }

    pub fn display_message(&self) -> &'static str {
        match self.cancelled_by {
            ToolCancellationSource::User => "The operation was cancelled by the user.",
            ToolCancellationSource::Timeout => "The operation was cancelled because it timed out.",
            ToolCancellationSource::System => "The operation was cancelled by the system.",
        }
    }

    pub fn cancelled_by_label(&self) -> &'static str {
        match self.cancelled_by {
            ToolCancellationSource::User => "user",
            ToolCancellationSource::Timeout => "timeout",
            ToolCancellationSource::System => "system",
        }
    }
}

/// Source of a tool cancellation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolCancellationSource {
    User,
    Timeout,
    System,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListAgentSessionsRequest {
    pub cursor: Option<SessionListCursorDto>,
    pub limit: Option<u64>,
    /// Case-insensitive substring match on session name/id and assistant name/config.
    #[serde(default)]
    pub search: Option<String>,
    /// When true, only bookmarked sessions are returned.
    #[serde(default)]
    pub bookmarked_only: Option<bool>,
    /// When set, only sessions with this status are returned (`idle`, `busy`, …).
    #[serde(default)]
    pub status: Option<String>,
    /// When true, only sessions owned by a `GLOBAL` scheduled task are returned (#3340).
    #[serde(default)]
    pub scheduled_only: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListCursorDto {
    pub updated_at: i64,
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionListResponse {
    pub items: Vec<crate::server::handlers::SessionListItem>,
    pub next_cursor: Option<SessionListCursorDto>,
}

impl From<SessionListCursor> for SessionListCursorDto {
    fn from(value: SessionListCursor) -> Self {
        Self {
            updated_at: value.updated_at,
            id: value.id,
        }
    }
}

impl From<SessionListCursorDto> for SessionListCursor {
    fn from(value: SessionListCursorDto) -> Self {
        Self {
            updated_at: value.updated_at,
            id: value.id,
        }
    }
}

impl From<SessionListPage> for AgentSessionListResponse {
    fn from(value: SessionListPage) -> Self {
        Self {
            items: value
                .items
                .into_iter()
                .map(|session| crate::server::handlers::SessionListItem {
                    session,
                    open_elsewhere: false,
                    waiting_for_slot: false,
                })
                .collect(),
            next_cursor: value.next_cursor.map(Into::into),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::llm::types::{
        AgentRuntimeErrorClass, AgentRuntimeErrorType, SessionLastError,
    };
    use crate::agent::runtime_state::SessionRuntimeState;
    use crate::repositories::SessionStatus;

    fn session_metadata() -> SessionMetadata {
        SessionMetadata {
            id: "sess-1".to_string(),
            name: None,
            status: SessionStatus::Error,
            model: "gpt-5".to_string(),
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
            created_at: 0,
            updated_at: 0,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: crate::agent::ExecutionMode::Normal,
            workspace_override: None,
            workspace_isolation: WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
        }
    }

    /// #3399: the open response carries the stored summary in camelCase, and
    /// a missing summary serializes as `null`.
    #[test]
    fn agent_open_session_response_serializes_last_error_in_camel_case() {
        let response = AgentOpenSessionResponse {
            session: session_metadata(),
            messages: MessageSlice {
                items: vec![],
                has_more_before: false,
                oldest_cursor: None,
            },
            pending_approvals: vec![],
            pending_user_prompt: None,
            waiting_for_slot: false,
            runtime_state: SessionRuntimeState::default(),
            last_error: Some(SessionLastError {
                error_type: AgentRuntimeErrorType::AiServiceError,
                error_class: Some(AgentRuntimeErrorClass::ServerFault),
                error_code: Some("HTTP_503".to_string()),
                recoverable: false,
            }),
            preflight_token_metrics: None,
        };
        let value = serde_json::to_value(&response).expect("serialize");
        assert_eq!(value["lastError"]["errorType"], "AI_SERVICE_ERROR");
        assert_eq!(value["lastError"]["errorClass"], "serverFault");
        assert_eq!(value["lastError"]["errorCode"], "HTTP_503");
        assert_eq!(value["lastError"]["recoverable"], false);
        // The restored gauge (#3526) travels as camelCase and is null when the
        // session has no stored metrics.
        assert!(value["preflightTokenMetrics"].is_null());

        let without_summary = AgentOpenSessionResponse {
            last_error: None,
            ..response
        };
        let value = serde_json::to_value(&without_summary).expect("serialize");
        assert_eq!(value["lastError"], serde_json::Value::Null);
    }
}
