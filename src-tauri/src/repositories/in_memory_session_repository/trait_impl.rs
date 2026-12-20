//! The single `SessionRepository` trait impl for
//! [`InMemorySessionRepository`](super::InMemorySessionRepository).
//!
//! Rust allows only one trait impl per type per crate, so the method bodies
//! live in the family modules as inherent methods and each trait method here
//! delegates to its same-named inherent method. Inherent methods shadow trait
//! methods in method resolution, so `self.name(...)` inside a trait method
//! body calls the family module's implementation — not itself.

use super::super::error::DbError;
use super::super::session_repository::{
    SessionAttentionReason, SessionListCursor, SessionListPage, SessionMetadata, SessionRepository,
    SessionStatus, SessionToolOverride,
};
use super::InMemorySessionRepository;
use crate::agent::events::PreflightTokenMetrics;
use crate::agent::llm::types::SessionLastError;
use crate::execution_mode::ExecutionMode;
use async_trait::async_trait;

#[async_trait]
impl SessionRepository for InMemorySessionRepository {
    async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError> {
        self.upsert_session(session).await
    }

    async fn get_session(&self, session_id: &str) -> Result<Option<SessionMetadata>, DbError> {
        self.get_session(session_id).await
    }

    async fn update_status(
        &self,
        session_id: &str,
        status: SessionStatus,
        reason: Option<&str>,
    ) -> Result<(), DbError> {
        self.update_status(session_id, status, reason).await
    }

    async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError> {
        self.set_last_error(session_id, value).await
    }

    async fn get_last_error(&self, session_id: &str) -> Result<Option<SessionLastError>, DbError> {
        self.get_last_error(session_id).await
    }

    async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&PreflightTokenMetrics>,
    ) -> Result<(), DbError> {
        self.set_last_preflight_token_metrics(session_id, value)
            .await
    }

    async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<PreflightTokenMetrics>, DbError> {
        self.get_last_preflight_token_metrics(session_id).await
    }

    async fn update_session_config(
        &self,
        session_id: &str,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<(), DbError> {
        self.update_session_config(session_id, model, provider)
            .await
    }

    async fn update_assistant_id(
        &self,
        session_id: &str,
        assistant_id: Option<String>,
    ) -> Result<(), DbError> {
        self.update_assistant_id(session_id, assistant_id).await
    }

    async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError> {
        self.update_name(session_id, name).await
    }

    async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        self.get_all_sessions().await
    }

    async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError> {
        self.get_all_session_ids().await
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
        self.list_sessions(
            cursor,
            limit,
            search,
            bookmarked_only,
            status,
            scheduled_only,
        )
        .await
    }

    async fn count_sessions(
        &self,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<u64, DbError> {
        self.count_sessions(search, bookmarked_only, status, scheduled_only)
            .await
    }

    async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        self.list_attention_sessions().await
    }

    async fn get_child_session_ids(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        self.get_child_session_ids(parent_session_id).await
    }

    async fn get_child_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError> {
        self.get_child_sessions(parent_session_id).await
    }

    async fn get_sessions_by_org_id(&self, org_id: &str) -> Result<Vec<SessionMetadata>, DbError> {
        self.get_sessions_by_org_id(org_id).await
    }

    async fn delete_session(&self, session_id: &str) -> Result<(), DbError> {
        self.delete_session(session_id).await
    }

    async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError> {
        self.orphan_and_delete_session(session_id).await
    }

    async fn toggle_bookmark(&self, session_id: &str, bookmarked: bool) -> Result<(), DbError> {
        self.toggle_bookmark(session_id, bookmarked).await
    }

    async fn update_execution_mode(
        &self,
        session_id: &str,
        mode: ExecutionMode,
    ) -> Result<(), DbError> {
        self.update_execution_mode(session_id, mode).await
    }

    async fn update_workspace_override(
        &self,
        session_id: &str,
        override_path: Option<String>,
    ) -> Result<(), DbError> {
        self.update_workspace_override(session_id, override_path)
            .await
    }

    async fn update_session_tool_override(
        &self,
        session_id: &str,
        override_config: Option<&SessionToolOverride>,
    ) -> Result<(), DbError> {
        self.update_session_tool_override(session_id, override_config)
            .await
    }

    async fn update_org_identity(
        &self,
        session_id: &str,
        org_id: Option<String>,
        org_name: Option<String>,
        org_root_session_id: Option<String>,
    ) -> Result<(), DbError> {
        self.update_org_identity(session_id, org_id, org_name, org_root_session_id)
            .await
    }

    async fn update_last_viewed_at(
        &self,
        session_id: &str,
        last_viewed_at: i64,
    ) -> Result<(), DbError> {
        self.update_last_viewed_at(session_id, last_viewed_at).await
    }

    async fn update_attention(
        &self,
        session_id: &str,
        last_attention_at: i64,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        self.update_attention(session_id, last_attention_at, reason)
            .await
    }

    async fn clear_attention(
        &self,
        session_id: &str,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        self.clear_attention(session_id, reason).await
    }
}
