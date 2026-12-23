//! SQLite / SeaORM implementation of `SessionRepository`.

use async_trait::async_trait;
use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, Condition, DatabaseConnection, EntityTrait, PaginatorTrait,
    QueryFilter, QueryOrder, QuerySelect, Set,
};
use std::str::FromStr;

use crate::agent::events::PreflightTokenMetrics;
use crate::agent::llm::types::SessionLastError;
use crate::entity::{prelude::*, session};
use crate::execution_mode::ExecutionMode;
use crate::repositories::error::DbError;

use super::contract::SessionRepository;
use super::search::session_search_condition;
use super::types::{
    SessionAttentionReason, SessionListCursor, SessionListPage, SessionMetadata, SessionStatus,
    SessionToolOverride,
};

const SESSION_UPSERT_COLUMNS: [session::Column; 25] = [
    session::Column::Name,
    session::Column::Status,
    session::Column::StatusReason,
    session::Column::Model,
    session::Column::Provider,
    session::Column::AssistantId,
    session::Column::ParentSessionId,
    session::Column::LineageId,
    session::Column::Depth,
    session::Column::MaxDepth,
    session::Column::MaxFanout,
    session::Column::OrgId,
    session::Column::OrgName,
    session::Column::OrgRootSessionId,
    session::Column::UpdatedAt,
    session::Column::LastViewedAt,
    session::Column::LastMessageAt,
    session::Column::LastAttentionAt,
    session::Column::LastAttentionReason,
    session::Column::ExecutionMode,
    session::Column::WorkspaceOverride,
    session::Column::WorkspaceIsolation,
    session::Column::DockerConfigJson,
    session::Column::DockerContainerName,
    session::Column::DockerHostWorkspacePath,
];

/// Shared filter condition for `list_sessions` and `count_sessions` (#3353):
/// search, bookmark, status, and scheduled must stay equal between the two queries.
fn session_filter_condition(
    search: Option<&str>,
    bookmarked_only: bool,
    status: Option<&str>,
    scheduled_only: bool,
) -> Result<Condition, DbError> {
    let mut condition = Condition::all();

    if let Some(search_condition) = session_search_condition(search) {
        condition = condition.add(search_condition);
    }

    if bookmarked_only {
        condition = condition.add(session::Column::IsBookmarked.eq(true));
    }

    if let Some(status) = status.map(str::trim).filter(|value| !value.is_empty()) {
        // Reject unknown statuses rather than matching a literal no-row value.
        SessionStatus::from_str(status)?;
        condition = condition.add(session::Column::Status.eq(status));
    }

    if scheduled_only {
        // A session is task-owned while a `GLOBAL` task stores its id in
        // `scheduled_tasks.session_id` (populated after the first run, #3340).
        // The subquery mirrors the assistant-name search pattern in search.rs.
        condition = condition.add(Expr::cust(
            "id IN (SELECT session_id FROM scheduled_tasks WHERE task_category = 'GLOBAL' AND session_id IS NOT NULL)",
        ));
    }

    Ok(condition)
}

/// SQLite implementation of SessionRepository using SeaORM
#[derive(Debug, Clone)]
pub struct SqliteSessionRepository {
    db: DatabaseConnection,
}

impl SqliteSessionRepository {
    /// Create a new SQLite session repository with the given database connection
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    fn build_active_model(session: &SessionMetadata) -> Result<session::ActiveModel, DbError> {
        let docker_config_json = session
            .docker_config
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Failed to serialize Docker config for session {}: {}",
                    session.id, e
                ))
            })?;
        let tool_config_override_json = session
            .tool_config_override
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Failed to serialize tool config override for session {}: {}",
                    session.id, e
                ))
            })?;

        Ok(session::ActiveModel {
            id: Set(session.id.clone()),
            name: Set(session.name.clone()),
            status: Set(session.status.as_str().to_string()),
            model: Set(session.model.clone()),
            provider: Set(session.provider.clone()),
            assistant_id: Set(session.assistant_id.clone()),
            parent_session_id: Set(session.parent_session_id.clone()),
            lineage_id: Set(session.lineage_id.clone()),
            depth: Set(session.depth.and_then(|value| i32::try_from(value).ok())),
            max_depth: Set(session
                .max_depth
                .and_then(|value| i32::try_from(value).ok())),
            max_fanout: Set(session
                .max_fanout
                .and_then(|value| i32::try_from(value).ok())),
            org_id: Set(session.org_id.clone()),
            org_name: Set(session.org_name.clone()),
            org_root_session_id: Set(session.org_root_session_id.clone()),
            created_at: Set(session.created_at),
            updated_at: Set(session.updated_at),
            last_viewed_at: Set(session.last_viewed_at),
            last_message_at: Set(session.last_message_at),
            last_attention_at: Set(session.last_attention_at),
            last_attention_reason: Set(session
                .last_attention_reason
                .as_ref()
                .map(SessionAttentionReason::as_str)
                .map(str::to_string)),
            is_bookmarked: Set(session.is_bookmarked),
            execution_mode: Set(session.execution_mode.as_str().to_string()),
            workspace_override: Set(session.workspace_override.clone()),
            workspace_isolation: Set(session.workspace_isolation.as_str().to_string()),
            docker_config_json: Set(docker_config_json),
            docker_container_name: Set(session.docker_container_name.clone()),
            docker_host_workspace_path: Set(session.docker_host_workspace_path.clone()),
            status_reason: Set(session.status_reason.clone()),
            // Written on insert only: `ToolConfigOverrideJson` stays out of
            // `SESSION_UPSERT_COLUMNS` (#3517) so a stale metadata copy can
            // never clear an override stored by `update_session_tool_override`.
            tool_config_override_json: Set(tool_config_override_json),
            forked_from: Set(session.forked_from.clone()),
            // `last_error` is owned by `set_last_error`/`update_status` (#3399):
            // never write it from a metadata copy, or a stale `upsert_session`
            // would clear or resurrect a stored summary.
            last_error: sea_orm::ActiveValue::NotSet,
            // `last_preflight_token_metrics` is owned by
            // `set_last_preflight_token_metrics` (#3526) for the same reason:
            // a stale metadata copy must not clear the restored gauge.
            last_preflight_token_metrics: sea_orm::ActiveValue::NotSet,
            // `sessions.remote_node_id` is owned by the remote Session API
            // ownership writer (#3659): a metadata upsert must never clear or
            // claim the P2P peer that created the session.
            remote_node_id: sea_orm::ActiveValue::NotSet,
            // `sessions.version` is owned by the message-change triggers
            // (#2878): never write it from application code.
            version: sea_orm::ActiveValue::NotSet,
        })
    }

    async fn apply_partial_update(
        &self,
        active_model: session::ActiveModel,
    ) -> Result<(), DbError> {
        active_model.update(&self.db).await?;
        Ok(())
    }
}

#[async_trait]
impl SessionRepository for SqliteSessionRepository {
    async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError> {
        use sea_orm::sea_query::OnConflict;

        Session::insert(Self::build_active_model(session)?)
            .on_conflict(
                OnConflict::column(session::Column::Id)
                    .update_columns(SESSION_UPSERT_COLUMNS)
                    .to_owned(),
            )
            .exec(&self.db)
            .await?;

        Ok(())
    }

    async fn get_session(&self, session_id: &str) -> Result<Option<SessionMetadata>, DbError> {
        let result = Session::find_by_id(session_id).one(&self.db).await?;

        if let Some(model) = result {
            Ok(Some(SessionMetadata::try_from(model)?))
        } else {
            Ok(None)
        }
    }

    async fn update_status(
        &self,
        session_id: &str,
        status: SessionStatus,
        reason: Option<&str>,
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().timestamp_millis();

        session::ActiveModel {
            id: Set(session_id.to_string()),
            status: Set(status.as_str().to_string()),
            status_reason: Set(reason.map(str::to_string)),
            // Any later status change ends the stored error summary (#3399).
            last_error: Set(None),
            updated_at: Set(now),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError> {
        let stored = value
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| DbError::SerializationError(e.to_string()))?;

        session::ActiveModel {
            id: Set(session_id.to_string()),
            last_error: Set(stored),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn get_last_error(&self, session_id: &str) -> Result<Option<SessionLastError>, DbError> {
        let model = Session::find_by_id(session_id).one(&self.db).await?;
        // Stored text that is not valid JSON reads as no summary (#3399).
        Ok(model
            .and_then(|row| row.last_error)
            .and_then(|text| serde_json::from_str::<SessionLastError>(&text).ok()))
    }

    async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&PreflightTokenMetrics>,
    ) -> Result<(), DbError> {
        let stored = value
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| DbError::SerializationError(e.to_string()))?;

        session::ActiveModel {
            id: Set(session_id.to_string()),
            last_preflight_token_metrics: Set(stored),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<PreflightTokenMetrics>, DbError> {
        let model = Session::find_by_id(session_id).one(&self.db).await?;
        // Stored text that is not valid JSON reads as no metrics (#3526).
        Ok(model
            .and_then(|row| row.last_preflight_token_metrics)
            .and_then(|text| serde_json::from_str::<PreflightTokenMetrics>(&text).ok()))
    }

    async fn update_session_config(
        &self,
        session_id: &str,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().timestamp_millis();

        let mut active_model = session::ActiveModel {
            id: Set(session_id.to_string()),
            updated_at: Set(now),
            ..Default::default()
        };

        if let Some(m) = model {
            active_model.model = Set(m);
        }
        if let Some(p) = provider {
            active_model.provider = Set(p);
        }

        active_model.update(&self.db).await?;

        Ok(())
    }

    async fn update_assistant_id(
        &self,
        session_id: &str,
        assistant_id: Option<String>,
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().timestamp_millis();

        session::ActiveModel {
            id: Set(session_id.to_string()),
            assistant_id: Set(assistant_id),
            updated_at: Set(now),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError> {
        self.apply_partial_update(session::ActiveModel {
            id: Set(session_id.to_string()),
            name: Set(Some(name)),
            ..Default::default()
        })
        .await
    }

    async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        let models = Session::find()
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .all(&self.db)
            .await?;

        let sessions: Result<Vec<SessionMetadata>, DbError> =
            models.into_iter().map(SessionMetadata::try_from).collect();

        sessions
    }

    async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError> {
        let ids: Vec<String> = Session::find()
            .select_only()
            .column(session::Column::Id)
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .into_tuple()
            .all(&self.db)
            .await?;

        Ok(ids)
    }

    async fn list_sessions(
        &self,
        cursor: Option<SessionListCursor>,
        limit: u64,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<SessionListPage, DbError> {
        let normalized_limit = limit.clamp(1, 200);
        let mut condition =
            session_filter_condition(search, bookmarked_only, status, scheduled_only)?;

        if let Some(cursor) = cursor {
            condition = condition.add(
                Condition::any()
                    .add(session::Column::UpdatedAt.lt(cursor.updated_at))
                    .add(
                        Condition::all()
                            .add(session::Column::UpdatedAt.eq(cursor.updated_at))
                            .add(session::Column::Id.lt(cursor.id)),
                    ),
            );
        }

        let mut models = Session::find()
            .filter(condition)
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .limit(normalized_limit + 1)
            .all(&self.db)
            .await?;

        let next_cursor = if models.len() > normalized_limit as usize {
            models.truncate(normalized_limit as usize);
            models.last().map(|model| SessionListCursor {
                updated_at: model.updated_at,
                id: model.id.clone(),
            })
        } else {
            None
        };

        let items = models
            .into_iter()
            .map(SessionMetadata::try_from)
            .collect::<Result<Vec<_>, _>>()?;

        Ok(SessionListPage { items, next_cursor })
    }

    async fn count_sessions(
        &self,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<u64, DbError> {
        let condition = session_filter_condition(search, bookmarked_only, status, scheduled_only)?;
        let count = Session::find().filter(condition).count(&self.db).await?;
        Ok(count)
    }

    async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        let models = Session::find()
            .filter(session::Column::LastAttentionAt.is_not_null())
            .filter(
                Condition::any()
                    .add(session::Column::LastViewedAt.is_null())
                    .add(
                        Expr::col(session::Column::LastAttentionAt)
                            .gt(Expr::col(session::Column::LastViewedAt)),
                    ),
            )
            .order_by_desc(session::Column::LastAttentionAt)
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .all(&self.db)
            .await?;

        models.into_iter().map(SessionMetadata::try_from).collect()
    }

    async fn get_child_session_ids(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        let ids: Vec<String> = Session::find()
            .select_only()
            .column(session::Column::Id)
            .filter(session::Column::ParentSessionId.eq(parent_session_id))
            .order_by_desc(session::Column::CreatedAt)
            .order_by_desc(session::Column::Id)
            .into_tuple()
            .all(&self.db)
            .await?;

        Ok(ids)
    }

    async fn get_child_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError> {
        let models = Session::find()
            .filter(session::Column::ParentSessionId.eq(parent_session_id))
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .all(&self.db)
            .await?;

        models.into_iter().map(SessionMetadata::try_from).collect()
    }

    async fn get_sessions_by_org_id(&self, org_id: &str) -> Result<Vec<SessionMetadata>, DbError> {
        let models = Session::find()
            .filter(session::Column::OrgId.eq(org_id))
            .order_by_desc(session::Column::UpdatedAt)
            .order_by_desc(session::Column::Id)
            .all(&self.db)
            .await?;

        models.into_iter().map(SessionMetadata::try_from).collect()
    }

    async fn delete_session(&self, session_id: &str) -> Result<(), DbError> {
        Session::delete_by_id(session_id).exec(&self.db).await?;
        Ok(())
    }

    async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError> {
        // Nullify parent_session_id for direct children
        session::Entity::update_many()
            .col_expr(
                session::Column::ParentSessionId,
                Expr::value(Option::<String>::None),
            )
            .filter(session::Column::ParentSessionId.eq(session_id.to_string()))
            .exec(&self.db)
            .await?;

        // Delete only this session (children are now top-level orphans)
        Session::delete_by_id(session_id).exec(&self.db).await?;
        Ok(())
    }

    async fn toggle_bookmark(&self, session_id: &str, bookmarked: bool) -> Result<(), DbError> {
        self.apply_partial_update(session::ActiveModel {
            id: Set(session_id.to_string()),
            is_bookmarked: Set(bookmarked),
            ..Default::default()
        })
        .await
    }

    async fn update_execution_mode(
        &self,
        session_id: &str,
        mode: ExecutionMode,
    ) -> Result<(), DbError> {
        self.apply_partial_update(session::ActiveModel {
            id: Set(session_id.to_string()),
            execution_mode: Set(mode.as_str().to_string()),
            ..Default::default()
        })
        .await
    }

    async fn update_workspace_override(
        &self,
        session_id: &str,
        override_path: Option<String>,
    ) -> Result<(), DbError> {
        self.apply_partial_update(session::ActiveModel {
            id: Set(session_id.to_string()),
            workspace_override: Set(override_path),
            ..Default::default()
        })
        .await
    }

    async fn update_session_tool_override(
        &self,
        session_id: &str,
        override_config: Option<&SessionToolOverride>,
    ) -> Result<(), DbError> {
        let override_json = override_config
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| {
                DbError::InvalidInput(format!(
                    "Failed to serialize tool config override for session {session_id}: {e}"
                ))
            })?;

        self.apply_partial_update(session::ActiveModel {
            id: Set(session_id.to_string()),
            tool_config_override_json: Set(override_json),
            ..Default::default()
        })
        .await
    }

    async fn update_org_identity(
        &self,
        session_id: &str,
        org_id: Option<String>,
        org_name: Option<String>,
        org_root_session_id: Option<String>,
    ) -> Result<(), DbError> {
        let now = chrono::Utc::now().timestamp_millis();

        session::ActiveModel {
            id: Set(session_id.to_string()),
            org_id: Set(org_id),
            org_name: Set(org_name),
            org_root_session_id: Set(org_root_session_id),
            updated_at: Set(now),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn update_last_viewed_at(
        &self,
        session_id: &str,
        last_viewed_at: i64,
    ) -> Result<(), DbError> {
        session::Entity::update_many()
            .col_expr(session::Column::LastViewedAt, Expr::value(Some(last_viewed_at)))
            .col_expr(
                session::Column::LastAttentionAt,
                Expr::cust_with_values(
                    "CASE WHEN last_attention_at IS NOT NULL AND last_attention_at <= ? THEN NULL ELSE last_attention_at END",
                    [last_viewed_at],
                ),
            )
            .col_expr(
                session::Column::LastAttentionReason,
                Expr::cust_with_values(
                    "CASE WHEN last_attention_at IS NOT NULL AND last_attention_at <= ? THEN NULL ELSE last_attention_reason END",
                    [last_viewed_at],
                ),
            )
            .filter(session::Column::Id.eq(session_id.to_string()))
            .exec(&self.db)
            .await?;

        Ok(())
    }

    async fn update_attention(
        &self,
        session_id: &str,
        last_attention_at: i64,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        session::ActiveModel {
            id: Set(session_id.to_string()),
            last_attention_at: Set(Some(last_attention_at)),
            last_attention_reason: Set(Some(reason.as_str().to_string())),
            ..Default::default()
        }
        .update(&self.db)
        .await?;

        Ok(())
    }

    async fn clear_attention(
        &self,
        session_id: &str,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        session::Entity::update_many()
            .col_expr(session::Column::LastAttentionAt, Expr::value(None::<i64>))
            .col_expr(
                session::Column::LastAttentionReason,
                Expr::value(None::<String>),
            )
            .filter(session::Column::Id.eq(session_id.to_string()))
            .filter(session::Column::LastAttentionReason.eq(reason.as_str()))
            .exec(&self.db)
            .await?;

        Ok(())
    }
}
