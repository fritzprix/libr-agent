//! Calling side of the remote Session API (#3659).
//!
//! [`RemoteSessionClient`] runs the five operations for a known peer node ID.
//! It creates the `request_id` / `message_id` values, and when a call fails
//! because the connection dropped, it reconnects and retries with the same ID
//! — the receiver's idempotency records then guarantee the operation ran at
//! most once.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::timeout;

use crate::agent::types::{CreateSessionRequest, CreateSessionResponse};
use crate::p2p::remote_session::protocol::{RemoteRequest, RemoteResponse, ResponseStatus};
use crate::p2p::remote_session::{REMOTE_ALPN, REMOTE_DIAL_TIMEOUT, REMOTE_READ_TIMEOUT};
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};

/// How many times a connection-level failure is retried with the same IDs.
const MAX_ATTEMPTS: usize = 3;
/// Base delay between retries; grows linearly with the attempt number.
const RETRY_BACKOFF: Duration = Duration::from_millis(250);

/// Why a remote call did not produce a response body (#3659).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteCallError {
    /// The peer is not paired on this device; retrying cannot help.
    PeerNotFound(String),
    /// The connection dropped (dial, write, read, or timeout). Safe to retry
    /// with the same IDs: the receiver's idempotency records prevent double
    /// execution.
    ConnectionLost(String),
    /// The receiver refused the request (permission denial); retrying cannot
    /// help.
    Refused { code: String, message: String },
    /// The receiver ran the operation but it failed.
    BackendError(String),
    /// The peer answered with something that is not a valid response.
    Protocol(String),
}

impl std::fmt::Display for RemoteCallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PeerNotFound(peer) => write!(f, "peer not paired: {peer}"),
            Self::ConnectionLost(reason) => write!(f, "connection lost: {reason}"),
            Self::Refused { code, message } => write!(f, "refused ({code}): {message}"),
            Self::BackendError(message) => write!(f, "remote operation failed: {message}"),
            Self::Protocol(reason) => write!(f, "invalid peer response: {reason}"),
        }
    }
}

impl std::error::Error for RemoteCallError {}

impl RemoteCallError {
    /// True when the failure was a dropped connection and the call can be
    /// retried with the same IDs (#3659).
    pub fn is_connection_lost(&self) -> bool {
        matches!(self, Self::ConnectionLost(_))
    }
}

/// Transports one request to a peer and returns its response (#3659). The
/// seam lets tests simulate a dropped connection without racing the wire.
#[async_trait]
pub trait PeerTransport: Send + Sync {
    async fn call(
        &self,
        peer: &str,
        request: &RemoteRequest,
    ) -> Result<RemoteResponse, RemoteCallError>;
}

/// The production transport: one fresh connection per call, dialed with the
/// remote Session API ALPN from the peer's stored record (#3659).
pub struct IrohTransport {
    endpoint: iroh::endpoint::Endpoint,
    peers: SqliteKnownPeersRepository,
}

impl IrohTransport {
    pub fn new(endpoint: iroh::endpoint::Endpoint, peers: SqliteKnownPeersRepository) -> Self {
        Self { endpoint, peers }
    }
}

#[async_trait]
impl PeerTransport for IrohTransport {
    async fn call(
        &self,
        peer: &str,
        request: &RemoteRequest,
    ) -> Result<RemoteResponse, RemoteCallError> {
        let peer_model = self
            .peers
            .get(peer)
            .await
            .map_err(|error| RemoteCallError::PeerNotFound(format!("{peer}: {error}")))?
            .ok_or_else(|| RemoteCallError::PeerNotFound(peer.to_string()))?;
        let addr = crate::p2p::service::endpoint_addr_from_peer(&peer_model)
            .map_err(|error| RemoteCallError::PeerNotFound(error.to_string()))?;

        let conn = timeout(
            REMOTE_DIAL_TIMEOUT,
            self.endpoint.connect(addr, REMOTE_ALPN),
        )
        .await
        .map_err(|_| RemoteCallError::ConnectionLost("dial timed out".to_string()))?
        .map_err(|error| RemoteCallError::ConnectionLost(format!("dial failed: {error}")))?;
        let (mut send, mut recv) = conn
            .open_bi()
            .await
            .map_err(|error| RemoteCallError::ConnectionLost(format!("open_bi failed: {error}")))?;
        let bytes = serde_json::to_vec(request)
            .map_err(|error| RemoteCallError::Protocol(format!("request serialize: {error}")))?;
        send.write_all(&bytes)
            .await
            .map_err(|error| RemoteCallError::ConnectionLost(format!("write failed: {error}")))?;
        send.finish()
            .map_err(|error| RemoteCallError::ConnectionLost(format!("finish failed: {error}")))?;
        let reply = timeout(
            REMOTE_READ_TIMEOUT,
            recv.read_to_end(crate::server::routes::SESSION_API_JSON_BODY_LIMIT as usize),
        )
        .await
        .map_err(|_| RemoteCallError::ConnectionLost("response read timed out".to_string()))?
        .map_err(|error| {
            RemoteCallError::ConnectionLost(format!("response read failed: {error}"))
        })?;
        let response: RemoteResponse = serde_json::from_slice(&reply).map_err(|error| {
            RemoteCallError::Protocol(format!("invalid response JSON: {error}"))
        })?;
        conn.close(0u8.into(), b"done");
        Ok(response)
    }
}

/// The remote Session API client for one device (#3659).
pub struct RemoteSessionClient {
    transport: Arc<dyn PeerTransport>,
}

impl RemoteSessionClient {
    pub fn new(transport: Arc<dyn PeerTransport>) -> Self {
        Self { transport }
    }

    /// Creates a session on `peer`, like `POST /api/sessions`. The generated
    /// `request_id` makes a connection-drop retry return the first session
    /// instead of creating a second one.
    pub async fn create_session(
        &self,
        peer: &str,
        session: CreateSessionRequest,
    ) -> Result<CreateSessionResponse, RemoteCallError> {
        let request_id = uuid::Uuid::new_v4().to_string();
        let body = self
            .call(
                peer,
                &RemoteRequest::CreateSession {
                    request_id,
                    session: Box::new(session),
                },
            )
            .await?;
        serde_json::from_value(body)
            .map_err(|error| RemoteCallError::Protocol(format!("create_session body: {error}")))
    }

    /// Sends a message to a session on `peer`, like
    /// `POST /api/sessions/:id/messages`. The generated `message_id` makes a
    /// connection-drop retry deliver the message only once.
    pub async fn send_message(
        &self,
        peer: &str,
        session_id: &str,
        content: &str,
    ) -> Result<serde_json::Value, RemoteCallError> {
        let message_id = uuid::Uuid::new_v4().to_string();
        self.call(
            peer,
            &RemoteRequest::SendMessage {
                session_id: session_id.to_string(),
                message_id,
                content: content.to_string(),
            },
        )
        .await
    }

    /// Reads the session status on `peer`, like `GET /api/sessions/:id`.
    pub async fn get_session(
        &self,
        peer: &str,
        session_id: &str,
    ) -> Result<serde_json::Value, RemoteCallError> {
        self.call(
            peer,
            &RemoteRequest::GetSession {
                session_id: session_id.to_string(),
            },
        )
        .await
    }

    /// Reads session messages on `peer`, like `GET /api/sessions/:id/messages`.
    pub async fn get_messages(
        &self,
        peer: &str,
        session_id: &str,
        limit: Option<u64>,
    ) -> Result<serde_json::Value, RemoteCallError> {
        self.call(
            peer,
            &RemoteRequest::GetMessages {
                session_id: session_id.to_string(),
                limit,
            },
        )
        .await
    }

    /// Terminates a session on `peer`, like `POST /api/sessions/:id/terminate`.
    pub async fn terminate_session(
        &self,
        peer: &str,
        session_id: &str,
    ) -> Result<serde_json::Value, RemoteCallError> {
        self.call(
            peer,
            &RemoteRequest::TerminateSession {
                session_id: session_id.to_string(),
            },
        )
        .await
    }

    /// Reads the peer's model and provider settings for the import dialog
    /// (#3662). `include_api_keys` decides whether the answer carries `apiKey`
    /// values; neither side logs the answer body.
    pub async fn get_model_settings(
        &self,
        peer: &str,
        include_api_keys: bool,
    ) -> Result<serde_json::Value, RemoteCallError> {
        self.call(peer, &RemoteRequest::GetModelSettings { include_api_keys })
            .await
    }

    /// Lists the peer's assistant configurations (#3887): `{"assistants":
    /// [{"id", "name", "description"}]}`. Read-only; never carries system
    /// prompts or secrets.
    pub async fn list_assistants(&self, peer: &str) -> Result<serde_json::Value, RemoteCallError> {
        self.call(peer, &RemoteRequest::ListAssistants).await
    }

    /// One logical call with bounded retries: a connection-level failure
    /// reconnects and retries with the same request IDs (#3659); refusals,
    /// backend errors, and protocol errors are returned as-is.
    async fn call(
        &self,
        peer: &str,
        request: &RemoteRequest,
    ) -> Result<serde_json::Value, RemoteCallError> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.transport.call(peer, request).await {
                Ok(response) => {
                    return match response.status {
                        ResponseStatus::Ok => Ok(response.body),
                        ResponseStatus::Refused => Err(RemoteCallError::Refused {
                            code: response
                                .error_code()
                                .unwrap_or_else(|| "unknown".to_string()),
                            message: response.error_message(),
                        }),
                        ResponseStatus::Error => {
                            Err(RemoteCallError::BackendError(response.error_message()))
                        }
                    };
                }
                Err(error) if error.is_connection_lost() && attempt < MAX_ATTEMPTS => {
                    log::debug!(
                        "remote session call to {peer} lost connection (attempt {attempt}): {error}; retrying with the same IDs"
                    );
                    tokio::time::sleep(RETRY_BACKOFF * attempt as u32).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}
