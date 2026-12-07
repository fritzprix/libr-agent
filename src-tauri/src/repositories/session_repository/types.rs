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
            forked_from: None,
        }
    }
}
