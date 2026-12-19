use super::error::DbError;
use super::session_repository::{
    SessionAttentionReason, SessionListCursor, SessionListPage, SessionMetadata, SessionRepository,
    SessionStatus, SessionToolOverride,
};
use crate::agent::events::PreflightTokenMetrics;
use crate::agent::llm::types::SessionLastError;
use crate::execution_mode::ExecutionMode;
use async_trait::async_trait;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::RwLock;

/// In-memory implementation of SessionRepository for ephemeral sessions
///
/// This implementation stores session data in memory only, without DB persistence.
/// Ideal for temporary sessions that are converted to persistent later.
///
/// # Features
/// - Zero DB interaction (instant operations)
/// - No race conditions (synchronous in-memory updates)
/// - Thread-safe with `Arc<RwLock>`
/// - Idempotent operations (safe to call multiple times)
///
/// # Use Cases
/// - Ephemeral agent sessions (temporary, client-side only)
/// - Testing without database setup
/// - Mock implementations for unit tests
#[derive(Debug, Clone)]
pub struct InMemorySessionRepository {
    sessions: Arc<RwLock<HashMap<String, SessionMetadata>>>,
    /// Serialized `SessionLastError` per session (#3399). Kept out of
    /// `SessionMetadata` so `upsert_session` cannot write the column back
    /// from a stale copy.
    last_errors: Arc<RwLock<HashMap<String, String>>>,
    /// Serialized `PreflightTokenMetrics` per session (#3526), kept out of
    /// `SessionMetadata` for the same reason as `last_errors`.
    last_preflight_token_metrics: Arc<RwLock<HashMap<String, String>>>,
}

impl InMemorySessionRepository {
    /// Create a new in-memory session repository
    ///
    /// # Example
    /// ```rust
    /// use tauri_mcp_agent_lib::repositories::InMemorySessionRepository;
    /// let repo = InMemorySessionRepository::new();
    /// ```
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            last_errors: Arc::new(RwLock::new(HashMap::new())),
            last_preflight_token_metrics: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Get the number of sessions currently stored
    ///
    /// Useful for testing and debugging
    pub async fn count(&self) -> usize {
        let sessions = self.sessions.read().await;
        sessions.len()
    }

    /// Clear all sessions
    ///
    /// Useful for testing
    pub async fn clear(&self) {
        let mut sessions = self.sessions.write().await;
        sessions.clear();
    }

    /// Applies the search, bookmark, and status filters shared by
    /// `list_sessions` and `count_sessions` (#3353), so the two stay equal.
    fn retain_filtered(
        result: &mut Vec<SessionMetadata>,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
    ) -> Result<(), DbError> {
        if let Some(query) = search.map(str::trim).filter(|value| !value.is_empty()) {
            let lower_query = query.to_lowercase();
            result.retain(|session| {
                session
                    .name
                    .as_deref()
                    .unwrap_or("")
                    .to_lowercase()
                    .contains(&lower_query)
                    || session.id.to_lowercase().contains(&lower_query)
            });
        }

        if bookmarked_only {
            result.retain(|session| session.is_bookmarked);
        }

        if let Some(status) = status.map(str::trim).filter(|value| !value.is_empty()) {
            let parsed = SessionStatus::from_str(status)?;
            result.retain(|session| session.status == parsed);
        }

        Ok(())
    }
}

impl Default for InMemorySessionRepository {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SessionRepository for InMemorySessionRepository {
    /// Insert or update session metadata in memory
    ///
    /// This operation is instant (no DB I/O) and idempotent.
    async fn upsert_session(&self, session: &SessionMetadata) -> Result<(), DbError> {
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
    async fn get_session(&self, session_id: &str) -> Result<Option<SessionMetadata>, DbError> {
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
    async fn update_status(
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

    /// Store the summary of the error that ended the last turn (#3399)
    async fn set_last_error(
        &self,
        session_id: &str,
        value: Option<&SessionLastError>,
    ) -> Result<(), DbError> {
        let mut last_errors = self.last_errors.write().await;
        match value {
            Some(summary) => {
                let stored = serde_json::to_string(summary)
                    .map_err(|e| DbError::SerializationError(e.to_string()))?;
                last_errors.insert(session_id.to_string(), stored);
            }
            None => {
                last_errors.remove(session_id);
            }
        }
        Ok(())
    }

    /// Read the stored error summary; `None` when absent or not valid JSON
    async fn get_last_error(&self, session_id: &str) -> Result<Option<SessionLastError>, DbError> {
        let last_errors = self.last_errors.read().await;
        Ok(last_errors
            .get(session_id)
            .and_then(|text| serde_json::from_str::<SessionLastError>(text).ok()))
    }

    /// Store the newest preflight token metrics for the session (#3526)
    async fn set_last_preflight_token_metrics(
        &self,
        session_id: &str,
        value: Option<&PreflightTokenMetrics>,
    ) -> Result<(), DbError> {
        let mut metrics = self.last_preflight_token_metrics.write().await;
        match value {
            Some(entry) => {
                let stored = serde_json::to_string(entry)
                    .map_err(|e| DbError::SerializationError(e.to_string()))?;
                metrics.insert(session_id.to_string(), stored);
            }
            None => {
                metrics.remove(session_id);
            }
        }
        Ok(())
    }

    /// Read the stored preflight token metrics; `None` when absent or not
    /// valid JSON
    async fn get_last_preflight_token_metrics(
        &self,
        session_id: &str,
    ) -> Result<Option<PreflightTokenMetrics>, DbError> {
        let metrics = self.last_preflight_token_metrics.read().await;
        Ok(metrics
            .get(session_id)
            .and_then(|text| serde_json::from_str::<PreflightTokenMetrics>(text).ok()))
    }

    /// Update agent configuration
    ///
    /// Idempotent operation - silently succeeds if session doesn't exist.
    async fn update_session_config(
        &self,
        session_id: &str,
        model: Option<String>,
        provider: Option<String>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            if let Some(m) = model {
                session.model = m;
            }
            if let Some(p) = provider {
                session.provider = p;
            }
            session.updated_at = chrono::Utc::now().timestamp_millis();
            log::debug!("InMemory: Updated session config for {}", session_id);
        } else {
            log::debug!(
                "InMemory: Config update for non-existent session {} (idempotent skip)",
                session_id
            );
        }
        Ok(())
    }

    async fn update_assistant_id(
        &self,
        session_id: &str,
        assistant_id: Option<String>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.assistant_id = assistant_id;
            session.updated_at = chrono::Utc::now().timestamp_millis();
            log::debug!("InMemory: Updated assistant_id for {}", session_id);
        }
        Ok(())
    }

    async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.name = Some(name);
            log::debug!("InMemory: Updated session name for {}", session_id);
        } else {
            log::debug!(
                "InMemory: Name update for non-existent session {} (idempotent skip)",
                session_id
            );
        }
        Ok(())
    }

    /// Get all sessions stored in memory
    ///
    /// Returns sessions in arbitrary order (HashMap iteration order).
    async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let result: Vec<SessionMetadata> = sessions.values().cloned().collect();
        log::debug!("InMemory: Get all sessions -> {} sessions", result.len());
        Ok(result)
    }

    async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError> {
        let sessions = self.sessions.read().await;
        let mut list: Vec<(i64, String)> = sessions
            .values()
            .map(|s| (s.updated_at, s.id.clone()))
            .collect();
        list.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
        Ok(list.into_iter().map(|(_, id)| id).collect())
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
        // This repository stores sessions only; `scheduled_tasks.session_id`
        // ownership (#3340) is never recorded here, so no session is task-owned.
        if scheduled_only {
            return Ok(SessionListPage {
                items: vec![],
                next_cursor: None,
            });
        }
        let sessions = self.sessions.read().await;
        let normalized_limit = limit.clamp(1, 200) as usize;
        let mut result: Vec<SessionMetadata> = sessions.values().cloned().collect();

        result.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.id.cmp(&left.id))
        });

        if let Some(cursor) = cursor {
            result.retain(|session| {
                session.updated_at < cursor.updated_at
                    || (session.updated_at == cursor.updated_at && session.id < cursor.id)
            });
        }

        Self::retain_filtered(&mut result, search, bookmarked_only, status)?;

        let next_cursor = if result.len() > normalized_limit {
            let cursor_source = result[normalized_limit - 1].clone();
            result.truncate(normalized_limit);
            Some(SessionListCursor {
                updated_at: cursor_source.updated_at,
                id: cursor_source.id,
            })
        } else {
            None
        };

        Ok(SessionListPage {
            items: result,
            next_cursor,
        })
    }

    async fn count_sessions(
        &self,
        search: Option<&str>,
        bookmarked_only: bool,
        status: Option<&str>,
        scheduled_only: bool,
    ) -> Result<u64, DbError> {
        // No task ownership is recorded here (#3340), so the count is zero.
        if scheduled_only {
            return Ok(0);
        }
        let sessions = self.sessions.read().await;
        let mut result: Vec<SessionMetadata> = sessions.values().cloned().collect();
        Self::retain_filtered(&mut result, search, bookmarked_only, status)?;
        Ok(result.len() as u64)
    }

    async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let mut result: Vec<SessionMetadata> = sessions
            .values()
            .filter(|session| {
                let Some(last_attention_at) = session.last_attention_at else {
                    return false;
                };

                match session.last_viewed_at {
                    Some(last_viewed_at) => last_attention_at > last_viewed_at,
                    None => true,
                }
            })
            .cloned()
            .collect();

        result.sort_by(|left, right| {
            right
                .last_attention_at
                .cmp(&left.last_attention_at)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
                .then_with(|| right.id.cmp(&left.id))
        });

        Ok(result)
    }

    async fn get_child_session_ids(&self, parent_session_id: &str) -> Result<Vec<String>, DbError> {
        let sessions = self.sessions.read().await;
        let children = sessions
            .values()
            .filter(|s| s.parent_session_id.as_deref() == Some(parent_session_id))
            .map(|s| s.id.clone())
            .collect();
        Ok(children)
    }

    async fn get_child_sessions(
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

    async fn get_sessions_by_org_id(&self, org_id: &str) -> Result<Vec<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let mut results: Vec<SessionMetadata> = sessions
            .values()
            .filter(|s| s.org_id.as_deref() == Some(org_id))
            .cloned()
            .collect();
        results.sort_by(|left, right| {
            right
                .updated_at
                .cmp(&left.updated_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        Ok(results)
    }

    /// Delete a session from memory
    ///
    /// Idempotent - succeeds even if session doesn't exist.
    async fn delete_session(&self, session_id: &str) -> Result<(), DbError> {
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

    async fn orphan_and_delete_session(&self, session_id: &str) -> Result<(), DbError> {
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

    async fn toggle_bookmark(&self, session_id: &str, bookmarked: bool) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.is_bookmarked = bookmarked;
        }
        Ok(())
    }

    async fn update_execution_mode(
        &self,
        session_id: &str,
        mode: ExecutionMode,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.execution_mode = mode;
        }
        Ok(())
    }

    async fn update_workspace_override(
        &self,
        session_id: &str,
        override_path: Option<String>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.workspace_override = override_path;
        }
        Ok(())
    }

    async fn update_session_tool_override(
        &self,
        session_id: &str,
        override_config: Option<&SessionToolOverride>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.tool_config_override = override_config.cloned();
        }
        Ok(())
    }

    async fn update_org_identity(
        &self,
        session_id: &str,
        org_id: Option<String>,
        org_name: Option<String>,
        org_root_session_id: Option<String>,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.org_id = org_id;
            session.org_name = org_name;
            session.org_root_session_id = org_root_session_id;
            session.updated_at = chrono::Utc::now().timestamp_millis();
        }
        Ok(())
    }

    async fn update_last_viewed_at(
        &self,
        session_id: &str,
        last_viewed_at: i64,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_viewed_at = Some(last_viewed_at);
            if session
                .last_attention_at
                .is_some_and(|attention_at| last_viewed_at >= attention_at)
            {
                session.last_attention_at = None;
                session.last_attention_reason = None;
            }
        }
        Ok(())
    }

    async fn update_attention(
        &self,
        session_id: &str,
        last_attention_at: i64,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.last_attention_at = Some(last_attention_at);
            session.last_attention_reason = Some(reason);
        }
        Ok(())
    }

    async fn clear_attention(
        &self,
        session_id: &str,
        reason: SessionAttentionReason,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            if session.last_attention_reason == Some(reason) {
                session.last_attention_at = None;
                session.last_attention_reason = None;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::InMemorySessionRepository;
    use crate::repositories::session_repository::{
        SessionMetadata, SessionRepository, SessionStatus,
    };

    #[tokio::test]
    async fn test_new_repository_is_empty() {
        let repo = InMemorySessionRepository::new();
        assert_eq!(repo.count().await, 0);
    }

    #[tokio::test]
    async fn test_upsert_and_get_session() {
        let repo = InMemorySessionRepository::new();
        let session = SessionMetadata::test_fixture("test-session");

        repo.upsert_session(&session).await.unwrap();
        assert_eq!(repo.count().await, 1);

        let retrieved = repo.get_session("test-session").await.unwrap();
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().id, "test-session");
    }

    #[tokio::test]
    async fn test_update_status() {
        let repo = InMemorySessionRepository::new();
        let session = SessionMetadata {
            created_at: 100,
            updated_at: 100,
            ..SessionMetadata::test_fixture("test-session")
        };

        repo.upsert_session(&session).await.unwrap();
        repo.update_status("test-session", SessionStatus::Busy, None)
            .await
            .unwrap();

        let updated = repo.get_session("test-session").await.unwrap().unwrap();
        assert_eq!(updated.status, SessionStatus::Busy);
        assert!(updated.updated_at > 100);
    }

    #[tokio::test]
    async fn test_update_status_nonexistent_session_is_idempotent() {
        let repo = InMemorySessionRepository::new();
        let result = repo
            .update_status("nonexistent", SessionStatus::Busy, None)
            .await;
        assert!(result.is_ok());
    }

    #[tokio::test]
    async fn test_delete_session() {
        let repo = InMemorySessionRepository::new();
        let session = SessionMetadata {
            name: None,
            created_at: 100,
            updated_at: 100,
            ..SessionMetadata::test_fixture("test-session")
        };

        repo.upsert_session(&session).await.unwrap();
        assert_eq!(repo.count().await, 1);
        repo.delete_session("test-session").await.unwrap();
        assert_eq!(repo.count().await, 0);

        let retrieved = repo.get_session("test-session").await.unwrap();
        assert!(retrieved.is_none());
    }

    #[tokio::test]
    async fn test_get_all_sessions() {
        let repo = InMemorySessionRepository::new();

        for i in 0..3 {
            let session = SessionMetadata {
                id: format!("session-{i}"),
                name: Some(format!("Session {i}")),
                created_at: 100,
                updated_at: 100,
                ..SessionMetadata::test_fixture(format!("session-{i}"))
            };
            repo.upsert_session(&session).await.unwrap();
        }

        let all = repo.get_all_sessions().await.unwrap();
        assert_eq!(all.len(), 3);
    }

    #[tokio::test]
    async fn test_get_all_session_ids() {
        let repo = InMemorySessionRepository::new();

        for i in 0..3 {
            let session = SessionMetadata {
                id: format!("session-{i}"),
                name: Some(format!("Session {i}")),
                created_at: 100,
                updated_at: 100 + i as i64 * 10,
                ..SessionMetadata::test_fixture(format!("session-{i}"))
            };
            repo.upsert_session(&session).await.unwrap();
        }

        let ids = repo.get_all_session_ids().await.unwrap();
        assert_eq!(ids, vec!["session-2", "session-1", "session-0"]);
    }

    #[tokio::test]
    async fn test_clear() {
        let repo = InMemorySessionRepository::new();

        for i in 0..5 {
            let session = SessionMetadata {
                id: format!("session-{i}"),
                name: None,
                created_at: 100,
                updated_at: 100,
                ..SessionMetadata::test_fixture(format!("session-{i}"))
            };
            repo.upsert_session(&session).await.unwrap();
        }

        assert_eq!(repo.count().await, 5);
        repo.clear().await;
        assert_eq!(repo.count().await, 0);
    }

    #[tokio::test]
    async fn test_concurrent_access() {
        use std::sync::Arc;
        use tokio::task;

        let repo = Arc::new(InMemorySessionRepository::new());
        let mut handles = vec![];

        for i in 0..10 {
            let repo_clone = repo.clone();
            let handle = task::spawn(async move {
                let session = SessionMetadata {
                    id: format!("session-{i}"),
                    name: None,
                    created_at: 100,
                    updated_at: 100,
                    ..SessionMetadata::test_fixture(format!("session-{i}"))
                };
                repo_clone.upsert_session(&session).await.unwrap();
            });
            handles.push(handle);
        }

        for handle in handles {
            handle.await.unwrap();
        }

        assert_eq!(repo.count().await, 10);
    }

    /// #3517: the in-memory store round-trips the session tool override and
    /// clears it on an explicit `None`.
    #[tokio::test]
    async fn test_session_tool_override_round_trip_and_clear() {
        use crate::repositories::session_repository::SessionToolOverride;

        let repo = InMemorySessionRepository::new();
        let session = SessionMetadata::test_fixture("tool-override");
        repo.upsert_session(&session).await.unwrap();

        let override_config = SessionToolOverride {
            builtin_services: Some(vec!["planning".to_string()]),
            mcp_server_ids: Some(vec!["github".to_string()]),
        };
        repo.update_session_tool_override("tool-override", Some(&override_config))
            .await
            .unwrap();
        assert_eq!(
            repo.get_session("tool-override")
                .await
                .unwrap()
                .unwrap()
                .tool_config_override,
            Some(override_config.clone())
        );

        // A stale metadata upsert (carrying `None`) must not wipe the stored
        // override — the same guarantee `SqliteSessionRepository` gets by
        // leaving the column out of `SESSION_UPSERT_COLUMNS` (#3517).
        repo.upsert_session(&session).await.unwrap();
        assert_eq!(
            repo.get_session("tool-override")
                .await
                .unwrap()
                .unwrap()
                .tool_config_override,
            Some(override_config),
            "upsert_session must preserve a stored tool override"
        );

        repo.update_session_tool_override("tool-override", None)
            .await
            .unwrap();
        assert!(repo
            .get_session("tool-override")
            .await
            .unwrap()
            .unwrap()
            .tool_config_override
            .is_none());
    }
}
