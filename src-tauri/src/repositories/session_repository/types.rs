//! Session metadata domain types, status/attention enums, and entity conversions.

use serde::{Deserialize, Serialize};
use std::str::FromStr;

use crate::entity::session;
use crate::execution_mode::ExecutionMode;
use crate::models::workspace_isolation::{DockerWorkspaceConfig, WorkspaceIsolationMode};
use crate::repositories::error::DbError;

/// Session status enum representing the agent workflow state
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Idle,
    Busy,
    Paused,
    Error,
    Queued,
    Provisioning,
}

impl SessionStatus {
    pub fn as_str(&self) -> &str {
        match self {
            SessionStatus::Idle => "idle",
            SessionStatus::Busy => "busy",
            SessionStatus::Paused => "paused",
            SessionStatus::Error => "error",
            SessionStatus::Queued => "queued",
            SessionStatus::Provisioning => "provisioning",
        }
    }
}

impl FromStr for SessionStatus {
    type Err = DbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "idle" => Ok(SessionStatus::Idle),
            "busy" => Ok(SessionStatus::Busy),
            "paused" => Ok(SessionStatus::Paused),
            "error" => Ok(SessionStatus::Error),
            "queued" => Ok(SessionStatus::Queued),
            "provisioning" => Ok(SessionStatus::Provisioning),
            _ => Err(DbError::InvalidInput(format!(
                "Invalid session status: {}",
                s
            ))),
        }
    }
}

/// Session attention reason used for notification-style unread state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionAttentionReason {
    RecurringStop,
    PendingApproval,
}

impl SessionAttentionReason {
    pub fn as_str(&self) -> &str {
        match self {
            SessionAttentionReason::RecurringStop => "recurringStop",
            SessionAttentionReason::PendingApproval => "pendingApproval",
        }
    }
}

impl FromStr for SessionAttentionReason {
    type Err = DbError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "recurringStop" => Ok(SessionAttentionReason::RecurringStop),
            "pendingApproval" => Ok(SessionAttentionReason::PendingApproval),
            _ => Err(DbError::InvalidInput(format!(
                "Invalid session attention reason: {}",
                s
            ))),
        }
    }
}

/// Session-scoped tool configuration override (#3517).
///
/// Each set field replaces the assistant's value for this session only; a
/// `None` field leaves the assistant's value untouched. Stored as JSON in
/// `sessions.tool_config_override_json` and applied at resolution time by
/// `agent::config_resolve::apply_session_tool_override` (#3518).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SessionToolOverride {
    /// Builtin service aliases (`["planning", "browser"]`) that replace the
    /// assistant's builtin list.
    #[serde(default)]
    pub builtin_services: Option<Vec<String>>,
    /// External MCP server ids that replace the assistant's list.
    #[serde(default)]
    pub mcp_server_ids: Option<Vec<String>>,
}

/// Session metadata stored in SQLite
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionMetadata {
    pub id: String,
    pub name: Option<String>,
    pub status: SessionStatus,
    pub model: String,
    pub provider: String,
    pub assistant_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub lineage_id: Option<String>,
    pub depth: Option<u32>,
    pub max_depth: Option<u32>,
    pub max_fanout: Option<u32>,
    pub org_id: Option<String>,
    pub org_name: Option<String>,
    pub org_root_session_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub last_viewed_at: Option<i64>,
    pub last_message_at: Option<i64>,
    pub last_attention_at: Option<i64>,
    pub last_attention_reason: Option<SessionAttentionReason>,
    pub is_bookmarked: bool,
    pub execution_mode: ExecutionMode,
    pub workspace_override: Option<String>,
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolationMode,
    pub docker_config: Option<DockerWorkspaceConfig>,
    pub docker_container_name: Option<String>,
    pub docker_host_workspace_path: Option<String>,
    /// Why the session has its current status (for example a Docker setup failure).
    /// Any status change without a reason clears it.
    #[serde(default)]
    pub status_reason: Option<String>,
    /// Session-scoped tool configuration override (#3517). `None` means the
    /// session uses the assistant's tool configuration unchanged.
    #[serde(default)]
    pub tool_config_override: Option<SessionToolOverride>,
    /// Original session id when a `--session` headless run was written back
    /// as a fork instead of merging (#2860); `None` for merged or fresh sessions.
    #[serde(default)]
    pub forked_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListCursor {
    pub updated_at: i64,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionListPage {
    pub items: Vec<SessionMetadata>,
    pub next_cursor: Option<SessionListCursor>,
}

impl TryFrom<session::Model> for SessionMetadata {
    type Error = DbError;

    fn try_from(model: session::Model) -> Result<Self, Self::Error> {
        let execution_mode = ExecutionMode::from_db(&model.execution_mode);
        let workspace_isolation = WorkspaceIsolationMode::from_str(&model.workspace_isolation)
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Invalid workspace isolation for session {}: {}",
                    model.id, e
                ))
            })?;
        let docker_config = model
            .docker_config_json
            .as_deref()
            .map(serde_json::from_str::<DockerWorkspaceConfig>)
            .transpose()
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Invalid Docker config JSON for session {}: {}",
                    model.id, e
                ))
            })?;
        let tool_config_override = model
            .tool_config_override_json
            .as_deref()
            .map(serde_json::from_str::<SessionToolOverride>)
            .transpose()
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Invalid tool config override JSON for session {}: {}",
                    model.id, e
                ))
            })?;
        Ok(SessionMetadata {
            id: model.id,
            name: model.name,
            status: SessionStatus::from_str(&model.status)?,
            model: model.model,
            provider: model.provider,
            assistant_id: model.assistant_id,
            parent_session_id: model.parent_session_id,
            lineage_id: model.lineage_id,
            depth: model.depth.and_then(|v| u32::try_from(v).ok()),
            max_depth: model.max_depth.and_then(|v| u32::try_from(v).ok()),
            max_fanout: model.max_fanout.and_then(|v| u32::try_from(v).ok()),
            org_id: model.org_id,
            org_name: model.org_name,
            org_root_session_id: model.org_root_session_id,
            created_at: model.created_at,
            updated_at: model.updated_at,
            last_viewed_at: model.last_viewed_at,
            last_message_at: model.last_message_at,
            last_attention_at: model.last_attention_at,
            last_attention_reason: model
                .last_attention_reason
                .as_deref()
                .map(SessionAttentionReason::from_str)
                .transpose()?,
            is_bookmarked: model.is_bookmarked,
            execution_mode,
            workspace_override: model.workspace_override,
            workspace_isolation,
            docker_config,
            docker_container_name: model.docker_container_name,
            docker_host_workspace_path: model.docker_host_workspace_path,
            status_reason: model.status_reason,
            tool_config_override,
            forked_from: model.forked_from,
        })
    }
}

#[cfg(test)]
impl SessionMetadata {
    pub fn test_fixture(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            id: id.clone(),
            name: Some(format!("Test {id}")),
            status: SessionStatus::Idle,
            model: "gpt-4".to_string(),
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
            created_at: 1234567890,
            updated_at: 1234567890,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: ExecutionMode::Normal,
            workspace_override: None,
            workspace_isolation: WorkspaceIsolationMode::default(),
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            tool_config_override: None,
            forked_from: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SessionMetadata, SessionToolOverride};

    /// #3517: the new field is additive — a payload written before it existed
    /// still deserializes (and reads as `None`), and the field is camelCase.
    #[test]
    fn session_metadata_accepts_payloads_without_tool_config_override() {
        let fixture = SessionMetadata::test_fixture("payload");
        let mut value = serde_json::to_value(&fixture).expect("serialize");
        let object = value.as_object_mut().expect("object");
        assert!(
            object.contains_key("toolConfigOverride"),
            "the field must serialize as camelCase"
        );
        object.remove("toolConfigOverride");

        let decoded: SessionMetadata = serde_json::from_value(value).expect("deserialize");
        assert!(decoded.tool_config_override.is_none());
    }

    /// #3517: the override round-trips through JSON and keeps unset fields `None`.
    #[test]
    fn session_tool_override_serialization_round_trips() {
        let partial = SessionToolOverride {
            builtin_services: None,
            mcp_server_ids: Some(vec!["github".to_string()]),
        };
        let json = serde_json::to_string(&partial).expect("serialize");
        assert!(
            json.contains("mcpServerIds"),
            "camelCase field name: {json}"
        );
        let decoded: SessionToolOverride = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(decoded, partial);
        assert!(decoded.builtin_services.is_none());
    }
}
