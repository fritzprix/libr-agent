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
    #[serde(default)]
    pub runtime_state: crate::agent::runtime_state::SessionRuntimeState,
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
                })
                .collect(),
            next_cursor: value.next_cursor.map(Into::into),
        }
    }
}
