//! In-memory `SessionRepository` for ephemeral sessions.
//!
//! Split by method family (issue #3675). The struct, its inherent helpers,
//! and the whole-repository tests stay here; the `SessionRepository` trait
//! impl lives in one module per family:
//!
//! - `lifecycle` — upsert/get/update status/delete/orphan/children
//! - `listing` — get-all/list/count/attention-list/org lookup
//! - `configuration` — model, provider, assistant, name, execution mode,
//!   workspace/tool override, and org identity updates
//! - `attention` — bookmark, last-viewed, attention set/clear
//! - `diagnostics` — last-error and preflight token metrics stores
//! - `trait_impl` — the single `SessionRepository` impl; each method
//!   delegates to the same-named inherent method in its family module
//!   (inherent methods shadow trait methods, so this is not recursion)

use super::error::DbError;
use super::session_repository::{SessionMetadata, SessionStatus};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::RwLock;

mod attention;
mod configuration;
mod diagnostics;
mod lifecycle;
mod listing;
mod trait_impl;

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
