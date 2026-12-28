use super::{AgentService, SendSessionMessageResponse};
use crate::models::chat::{Message, MessageSource};
use crate::repositories::{SessionMetadata, SessionStatus};

impl AgentService {
    pub async fn send_message_to_session(
        manager: &crate::agent::AgentSessionManager,
        session_id: &str,
        content: String,
        source: Option<MessageSource>,
        reset: bool,
    ) -> Result<SendSessionMessageResponse, String> {
        Self::send_message_to_session_with_attachments(
            manager, session_id, content, None, source, reset,
        )
        .await
    }

    /// `send_message_to_session` plus caller-supplied message attachments
    /// (JSON array of attachment references, `None` when the sender has
    /// none). The HTTP `POST /api/sessions/:id/messages` path uses this so
    /// the UI-snapshot runner can queue attachment-only pending items
    /// (#3849). Messages deferred into a busy session wait in Tier 1
    /// (`idle`); [`send_message_to_session_with_attachments_and_tier`]
    /// selects another tier (#3859).
    pub async fn send_message_to_session_with_attachments(
        manager: &crate::agent::AgentSessionManager,
        session_id: &str,
        content: String,
        attachments: Option<serde_json::Value>,
        source: Option<MessageSource>,
        reset: bool,
    ) -> Result<SendSessionMessageResponse, String> {
        Self::send_message_to_session_with_attachments_and_tier(
            manager,
            session_id,
            content,
            attachments,
            source,
            reset,
            crate::models::pending::PendingTier::Idle,
        )
        .await
    }

    /// [`send_message_to_session_with_attachments`] with an explicit waiting
    /// tier for the busy-session pending queue (#3859): `PendingTier::Immediate`
    /// (Tier 2) is claimed at the start of the next LLM turn ahead of Tier 1.
    pub async fn send_message_to_session_with_attachments_and_tier(
        manager: &crate::agent::AgentSessionManager,
        session_id: &str,
        content: String,
        attachments: Option<serde_json::Value>,
        source: Option<MessageSource>,
        reset: bool,
        tier: crate::models::pending::PendingTier,
    ) -> Result<SendSessionMessageResponse, String> {
        // First verify that the session exists in the database
        let exists = manager.get_session(session_id).await?.is_some();
        if !exists {
            return Err(format!("Session not found: {}", session_id));
        }

        if reset {
            manager.reset_session(session_id).await?;
        }

        let session = load_or_resume_session(manager, session_id).await?;

        let mut message = Message::new_user_message(
            session_id.to_string(),
            content,
            source,
            crate::agent::extract_assistant_id_from_session(&session),
        );
        message.attachments = attachments;
        let message_id = message.id.clone();

        let outcome = manager
            .inject_messages_with_tier(session_id.to_string(), vec![message], tier)
            .await?;
        let status = if outcome.workflow_started {
            "processed"
        } else {
            "queued"
        };

        Ok(SendSessionMessageResponse {
            message_id,
            status: status.to_string(),
        })
    }
}

async fn load_or_resume_session(
    manager: &crate::agent::AgentSessionManager,
    session_id: &str,
) -> Result<SessionMetadata, String> {
    let persisted_session = manager
        .get_session(session_id)
        .await?
        .ok_or_else(|| format!("Session not found: {}", session_id))?;
    let is_active = {
        let active_sessions = manager.active_sessions_arc();
        let active = active_sessions.read().await;
        active.contains_key(session_id)
    };

    if is_active && !needs_docker_setup_retry(&persisted_session) {
        Ok(persisted_session)
    } else if is_active {
        // A failed Docker setup leaves the session active in memory. `resume_session` runs the
        // setup again; on failure it stores the cause as `statusReason` and returns it.
        manager.resume_session(session_id).await
    } else {
        log::info!(
            "Auto-resuming inactive session before send_message_to_session: {}",
            session_id
        );
        let resumed_session = manager.resume_session(session_id).await?;
        manager.init_session_with_messages(session_id).await?;
        Ok(resumed_session)
    }
}

fn needs_docker_setup_retry(session: &SessionMetadata) -> bool {
    session.workspace_isolation
        == crate::models::workspace_isolation::WorkspaceIsolationMode::Docker
        && session.status == SessionStatus::Error
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::workspace_isolation::WorkspaceIsolationMode;

    fn session(isolation: WorkspaceIsolationMode, status: SessionStatus) -> SessionMetadata {
        SessionMetadata {
            workspace_isolation: isolation,
            status,
            ..SessionMetadata::test_fixture("session")
        }
    }

    #[test]
    fn only_a_docker_session_in_error_retries_the_setup() {
        assert!(needs_docker_setup_retry(&session(
            WorkspaceIsolationMode::Docker,
            SessionStatus::Error
        )));
        assert!(!needs_docker_setup_retry(&session(
            WorkspaceIsolationMode::Docker,
            SessionStatus::Idle
        )));
        assert!(!needs_docker_setup_retry(&session(
            WorkspaceIsolationMode::Host,
            SessionStatus::Error
        )));
    }
}
