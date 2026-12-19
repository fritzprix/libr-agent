//! Attention family bodies: bookmark, last-viewed, and attention set/clear.
//!
//! Inherent methods on `InMemorySessionRepository`; the single
//! `SessionRepository` trait impl in `super::trait_impl` delegates here.

use super::super::error::DbError;
use super::super::session_repository::SessionAttentionReason;
use super::InMemorySessionRepository;

impl InMemorySessionRepository {
    pub(super) async fn toggle_bookmark(
        &self,
        session_id: &str,
        bookmarked: bool,
    ) -> Result<(), DbError> {
        let mut sessions = self.sessions.write().await;
        if let Some(session) = sessions.get_mut(session_id) {
            session.is_bookmarked = bookmarked;
        }
        Ok(())
    }

    pub(super) async fn update_last_viewed_at(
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

    pub(super) async fn update_attention(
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

    pub(super) async fn clear_attention(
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
