//! Configuration family bodies: model, provider, assistant, name, execution
//! mode, workspace/tool override, and org identity updates.
//!
//! Inherent methods on `InMemorySessionRepository`; the single
//! `SessionRepository` trait impl in `super::trait_impl` delegates here.

use super::super::error::DbError;
use super::super::session_repository::SessionToolOverride;
use super::InMemorySessionRepository;
use crate::execution_mode::ExecutionMode;

impl InMemorySessionRepository {
    /// Update agent configuration
    ///
    /// Idempotent operation - silently succeeds if session doesn't exist.
    pub(super) async fn update_session_config(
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

    pub(super) async fn update_assistant_id(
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

    pub(super) async fn update_name(&self, session_id: &str, name: String) -> Result<(), DbError> {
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

    pub(super) async fn update_execution_mode(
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

    pub(super) async fn update_workspace_override(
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

    pub(super) async fn update_session_tool_override(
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

    pub(super) async fn update_org_identity(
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
}
