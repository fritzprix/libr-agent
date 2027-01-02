//! Session operations of the remote Session API (#3659).
//!
//! The receiver runs each operation through the same service functions as the
//! HTTP Session API handlers, so a remote session behaves exactly like a
//! locally created one. The [`RemoteSessionBackend`] seam keeps the permission
//! and idempotency logic in [`super::handler`] testable without a live agent
//! manager; [`ManagerBackend`] is the production implementation.

use crate::agent::types::CreateSessionRequest;
use async_trait::async_trait;

/// Operation result: the JSON body returned to the caller, or the error
/// string reported as a `RemoteResponse::error`.
pub type BackendResult = Result<serde_json::Value, String>;

/// The five session operations a paired peer may run remotely (#3659).
///
/// `session_id` values are storage ids: the handler resolves caller-supplied
/// references (display ids, legacy suffixes) before calling.
#[async_trait]
pub trait RemoteSessionBackend: Send + Sync {
    /// Create a session, like `POST /api/sessions`
    /// (`AgentService::spawn_agent_with_source`).
    async fn create_session(&self, request: &CreateSessionRequest) -> BackendResult;

    /// Send a message, like `POST /api/sessions/:id/messages`
    /// (`AgentService::send_message_to_session`).
    async fn send_message(&self, session_id: &str, content: &str) -> BackendResult;

    /// Read the session status, like `GET /api/sessions/:id`
    /// (`session_status_snapshot`).
    async fn get_session(&self, session_id: &str) -> BackendResult;

    /// Read session messages, like `GET /api/sessions/:id/messages`.
    async fn get_messages(&self, session_id: &str, limit: Option<u64>) -> BackendResult;

    /// Terminate a session, like `POST /api/sessions/:id/terminate`
    /// (`AgentSessionManager::terminate_session` + `remove_lineage`).
    async fn terminate_session(&self, session_id: &str) -> BackendResult;
}

/// Production backend: delegates to the same service functions the HTTP
/// Session API handlers call.
pub struct ManagerBackend {
    manager: std::sync::Arc<crate::agent::AgentSessionManager>,
}

impl ManagerBackend {
    pub fn new(manager: std::sync::Arc<crate::agent::AgentSessionManager>) -> Self {
        Self { manager }
    }
}

#[async_trait]
impl RemoteSessionBackend for ManagerBackend {
    async fn create_session(&self, request: &CreateSessionRequest) -> BackendResult {
        use crate::server::handlers::helpers::{
            map_create_session_response_for_http, resolve_create_session_body_refs,
        };

        // The same body-ref resolution and spawn path as the HTTP handler
        // (`handlers/sessions/crud.rs`), so display-id parent references and
        // spawn validation behave identically.
        let body = resolve_create_session_body_refs(request.clone())
            .await
            .map_err(|(_, error)| error)?;
        let response = crate::services::AgentService::spawn_agent_with_source(
            &self.manager,
            body,
            Some(crate::models::chat::MessageSource::Api),
        )
        .await?;
        serde_json::to_value(map_create_session_response_for_http(response))
            .map_err(|error| format!("Failed to serialize session response: {error}"))
    }

    async fn send_message(&self, session_id: &str, content: &str) -> BackendResult {
        let response = crate::services::AgentService::send_message_to_session(
            &self.manager,
            session_id,
            content.to_string(),
            Some(crate::models::chat::MessageSource::Api),
            false,
        )
        .await?;
        // The same wire shape as the HTTP handler's `SendMessageResponse`.
        Ok(serde_json::json!({
            "id": response.message_id,
            "status": response.status,
        }))
    }

    async fn get_session(&self, session_id: &str) -> BackendResult {
        let snapshot = crate::server::handlers::session_status_snapshot(
            session_id,
            Some(self.manager.active_sessions().as_ref()),
            &self.manager.repositories().session,
        )
        .await?;
        match snapshot {
            Some(snapshot) => serde_json::to_value(snapshot)
                .map_err(|error| format!("Failed to serialize session status: {error}")),
            None => Err(format!("Session not found: {session_id}")),
        }
    }

    async fn get_messages(&self, session_id: &str, limit: Option<u64>) -> BackendResult {
        use crate::repositories::MessageRepository;
        use crate::server::handlers::helpers::map_message_for_http;
        use crate::server::handlers::messages::resolve_messages_limit;

        // The same limit bounds and existence check as the HTTP handler
        // (`handlers/messages.rs`).
        let limit = resolve_messages_limit(limit).map_err(|(_, error)| error)?;
        if self
            .manager
            .get_session(session_id)
            .await
            .map_err(|error| format!("Failed to validate session: {error}"))?
            .is_none()
        {
            return Err(format!("Session not found: {session_id}"));
        }
        let repo = crate::state::get_message_repository();
        let messages = repo
            .get_messages_by_session(session_id, limit)
            .await
            .map_err(|error| format!("Failed to fetch messages: {error}"))?;
        Ok(serde_json::json!({
            "messages": messages.into_iter().map(map_message_for_http).collect::<Vec<_>>(),
        }))
    }

    async fn terminate_session(&self, session_id: &str) -> BackendResult {
        self.manager
            .terminate_session(session_id.to_string())
            .await?;
        crate::services::agent_service::remove_lineage(session_id).await;
        Ok(serde_json::json!({ "success": true }))
    }
}
