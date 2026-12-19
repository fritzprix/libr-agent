//! Listing family bodies: get-all, paginated list, count, attention list,
//! and org lookup.
//!
//! Inherent methods on `InMemorySessionRepository`; the single
//! `SessionRepository` trait impl in `super::trait_impl` delegates here.

use super::super::error::DbError;
use super::super::session_repository::{SessionListCursor, SessionListPage, SessionMetadata};
use super::InMemorySessionRepository;

impl InMemorySessionRepository {
    /// Get all sessions stored in memory
    ///
    /// Returns sessions in arbitrary order (HashMap iteration order).
    pub(super) async fn get_all_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
        let sessions = self.sessions.read().await;
        let result: Vec<SessionMetadata> = sessions.values().cloned().collect();
        log::debug!("InMemory: Get all sessions -> {} sessions", result.len());
        Ok(result)
    }

    pub(super) async fn get_all_session_ids(&self) -> Result<Vec<String>, DbError> {
        let sessions = self.sessions.read().await;
        let mut list: Vec<(i64, String)> = sessions
            .values()
            .map(|s| (s.updated_at, s.id.clone()))
            .collect();
        list.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
        Ok(list.into_iter().map(|(_, id)| id).collect())
    }

    pub(super) async fn list_sessions(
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

    pub(super) async fn count_sessions(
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

    pub(super) async fn list_attention_sessions(&self) -> Result<Vec<SessionMetadata>, DbError> {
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

    pub(super) async fn get_sessions_by_org_id(
        &self,
        org_id: &str,
    ) -> Result<Vec<SessionMetadata>, DbError> {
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
}
