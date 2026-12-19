//! `SessionRepository` trait contract.

use crate::agent::events::PreflightTokenMetrics;
use crate::agent::llm::types::SessionLastError;
use async_trait::async_trait;

use crate::execution_mode::ExecutionMode;
use crate::repositories::error::DbError;

use super::types::{
    SessionAttentionReason, SessionListCursor, SessionListPage, SessionMetadata, SessionStatus,
    SessionToolOverride,
};

/// Session repository trait for abstraction and testability
#[async_trait]
pub trait SessionRepository: Send + Sync {
    /// Insert or update session metadata
    async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError>;

    /// Get session metadata by ID
    async fn get_session(&self, session_id: &str) -> Result<Option<SessionMetadata>, DbError>;

    /// Update session status and replace its status reason (`None` clears it).
    /// Every status change also clears the stored `last_error` summary (#3399).
    async fn update_status(
        &self,
        session_id: &str,
        status: SessionStatus,
        reason: Option<&str>,
    ) -> Result<(), DbError>;

    /// Store the summary of the error that ended the session's last turn
    /// (#3399); `None` clears it. Never carries provider raw text.
    async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError>;

    /// Read the stored error summary; `None` when absent or not valid JSON.
    async fn get_last_error(&self, session_id: &str) -> Result<Option<SessionLastError>, DbError>;

    /// Store the newest preflight token metrics for the session (#3526);
    /// `None` clears them. The status bar gauge is restored from here on
    /// session open, so a switch or restart paints the last known usage.
    async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&PreflightTokenMetrics>,
    ) -> Result<(), DbError>;

    /// Read the stored preflight token metrics; `None` when absent or not
    /// valid JSON.
    async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<PreflightTokenMetrics>, DbError>;

    /// Update session configuration (model and/or provider)
    async fn update_session_config(
        &self,
        session_id: &str,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<(), DbError>;

    /// Update the assistant binding for a session.
    async fn update_assistant_id(
        &self,
        session_id: &str,
        assistant_id: Option<String>,
    ) -> Result<(), DbError>;

    /// Update the user-visible session title without affecting activity ordering.
    async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError>;

    /// Get all sessions
    async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError>;

    /// Get all session IDs ordered by most recent activity
    async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError>;

    /// List sessions ordered by most recent activity with cursor pagination.
    ///
    /// When `search` is non-empty (after trim), results are restricted to sessions
    /// whose name/id or linked assistant name/config contain the query (case-insensitive).
    /// `bookmarked_only`, `status`, and `scheduled_only` further narrow the page before
    /// the limit is applied. `scheduled_only` keeps only sessions that a `GLOBAL`
    /// scheduled task owns (its id stored in `scheduled_tasks.session_id`, #3340).
    async fn list_sessions(
        &self,
        cursor: Option<SessionListCursor>,
        limit: u64,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<SessionListPage, DbError>;

    /// Count sessions matching the same filters as `list_sessions`, across all
    /// pages. `search`, `bookmarked_only`, `status`, and `scheduled_only` apply
    /// exactly as in `list_sessions`; the cursor and limit are ignored.
    async fn count_sessions(
        &self,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<u64, DbError>;

    /// List sessions that still have unread attention for notifications.
    async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError>;

    /// Get direct child session IDs for a parent session ID
    async fn get_child_session_ids(&self, parent_session_id: &str) -> Result<Vec<String>, DbError>;

    /// Get direct child session metadata for a parent session ID, sorted by updated_at descending
    async fn get_child_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError>;

    /// Get sessions belonging to a specific org ID, sorted by updated_at descending
    async fn get_sessions_by_org_id(&self, org_id: &str) -> Result<Vec<SessionMetadata>, DbError>;

    /// Delete a session
    async fn delete_session(&self, session_id: &str) -> Result<(), DbError>;

    /// Delete only this session, orphaning its direct children (set their parent_session_id to NULL)
    async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError>;

    /// Toggle the bookmark flag for a session
    async fn toggle_bookmark(&self, session_id: &str, bookmarked: bool) -> Result<(), DbError>;

    /// Update execution mode for a session.
    async fn update_execution_mode(
        &self,
        session_id: &str,
        mode: ExecutionMode,
    ) -> Result<(), DbError>;

    /// Persist the workspace override path for a session (None clears it)
    async fn update_workspace_override(
        &self,
        session_id: &str,
        override_path: Option<String>,
    ) -> Result<(), DbError>;

    /// Persist the session-scoped tool configuration override (#3517).
    /// `None` clears the override so the session falls back to the assistant's
    /// tool configuration.
    async fn update_session_tool_override(
        &self,
        session_id: &str,
        override_config: Option<&SessionToolOverride>,
    ) -> Result<(), DbError>;

    /// Persist org identity metadata for a session. Passing None clears the field.
    async fn update_org_identity(
        &self,
        session_id: &str,
        org_id: Option<String>,
        org_name: Option<String>,
        org_root_session_id: Option<String>,
    ) -> Result<(), DbError>;

    /// Persist the timestamp when the session was last viewed by the user.
    async fn update_last_viewed_at(
        &self,
        session_id: &str,
        last_viewed_at: i64,
    ) -> Result<(), DbError>;

    /// Persist an attention-worthy event for the session.
    async fn update_attention(
        &self,
        session_id: &str,
        last_attention_at: i64,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError>;

    /// Clear the session's attention marker when it still reports `reason`:
    /// what raised it no longer waits for the user (a timed-out tool approval,
    /// #3523).
    async fn clear_attention(
        &self,
        session_id: &str,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError>;
}
