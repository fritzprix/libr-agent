//! Lifecycle family bodies: upsert, get, status, delete, children.
//!
//! Inherent methods on `InMemorySessionRepository`; the single
//! `SessionRepository` trait impl in `super::trait_impl` delegates here.

use super::super::error::DbError;
use super::super::session_repository::{SessionMetadata, SessionStatus};
use super::InMemorySessionRepository;

impl InMemorySessionRepository {
    /// Insert or update session metadata in memory
    ///
    /// This operation is instant (no DB I/O) and idempotent.
    pub(super) async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        let mut stored = session.clone();
        // `ToolConfigOverrideJson` is out of `SESSION_UPSERT_COLUMNS` (#3517), so
        // an upsert never writes the column. Mirror that here: keep the stored
        // override when the session already exists, or a stale metadata copy
        // would wipe the value `update_session_tool_override` wrote.
        if let Some(existing) = sessions.get(&session.id) {
            stored.tool_config_override = existing.tool_config_override.clone();
        }
        sessions.insert(session.id.clone(), stored);
        log::debug!(
            "InMemory: Upserted session {} (name: {:?})",
            session.id,
            session.name
        );
        Ok(())
    }

    /// Get session metadata by ID
    ///
    /// Returns None if session doesn't exist.
    pub(super) async fn get_session(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let result = sessions.get(session_id).cloned();
        log::debug!(
            "InMemory: Get session {} -> {:?}",
            session_id,
            result.is_some()
        );
        Ok(result)
    }

    /// Update session status
    ///
    /// This operation is idempotent - if session doesn't exist, it silently succeeds.
    /// This matches the behavior needed for ephemeral sessions during creation.
    pub(super) async fn update_status(
        &self,
        session_id: &str,
        status: SessionStatus,
        reason: Option<&str>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.status = status.clone();
            session.status_reason = reason.map(str::to_string);
            session.updated_at = chrono::Utc::now().timestamp_millis();
            log::debug!(
                "InMemory: Updated status for {} to {:?}",
                session_id,
                status
            );
        } else {
            log::debug!(
                "InMemory: Status update for non-existent session {} (idempotent skip)",
                session_id
            );
        }
        // Any later status change ends the stored error summary (#3399),
        // in the same write that replaces `status_reason`.
        self.last_errors.write().await.remove(session_id);
        Ok(())
    }

    /// Delete a session from memory
    ///
    /// Idempotent - succeeds even if session doesn't exist.
    pub(super) async fn delete_session(&self, session_id: &str) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        let removed = sessions.remove(session_id);
        log::debug!(
            "InMemory: Delete session {} -> {}",
            session_id,
            if removed.is_some() {
                "removed"
            } else {
                "not found"
            }
        );
        Ok(())
    }

    pub(super) async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        // Nullify parent_session_id for direct children
        for s in sessions.values_mut() {
            if s.parent_session_id.as_deref() == Some(session_id) {
                s.parent_session_id = None;
            }
        }
        sessions.remove(session_id);
        Ok(())
    }

    pub(super) async fn get_child_session_ids(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<String>, DbError> {
        let sessions = self.sessions.read().await;
        let children = sessions
            .values()
            .filter(|s| s.parent_session_id.as_deref() == Some(parent_session_id))
            .map(|s| s.id.clone())
            .collect();
        Ok(children)
    }

    pub(super) async fn get_child_sessions(
        &self,
        parent_session_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let mut children: Vec<SessionMetadata> = sessions
            .values()
            .filter(|s| s.parent_session_id.as_deref() == Some(parent_session_id))
            .cloned()
            .collect();
        children.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(children)
    }
}
