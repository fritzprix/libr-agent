//! Wire protocol of the remote Session API (#3659).
//!
//! One application protocol for remote Session API requests: each request is
//! one JSON message with an operation name (`op`) and a body; each response is
//! one JSON message with a `status` and a `body`. Requests and responses are
//! exchanged over a single bidirectional iroh stream per call (the caller
//! writes the request, finishes the stream, and reads the response to the end).

use crate::agent::types::CreateSessionRequest;
use serde::{Deserialize, Serialize};

/// Refusal codes returned in `RemoteResponse::refused` bodies (#3659).
pub mod refusal {
    /// The peer is no longer paired (revoked or never paired).
    pub const PEER_NOT_PAIRED: &str = "peer_not_paired";
    /// The peer's `allow_remote_delegation` switch is off.
    pub const DELEGATION_DISABLED: &str = "delegation_disabled";
    /// The requested execution mode is above the peer's `max_execution_mode`.
    pub const MODE_EXCEEDS_MAXIMUM: &str = "mode_exceeds_maximum";
    /// The requested workspace path is outside the peer's `workspace_root`.
    pub const WORKSPACE_OUTSIDE_ROOT: &str = "workspace_outside_root";
    /// The session reference does not resolve to a stored session.
    pub const SESSION_NOT_FOUND: &str = "session_not_found";
    /// The session exists but another peer created it.
    pub const NOT_SESSION_OWNER: &str = "not_session_owner";
}

/// One remote Session API request: an operation name plus its body.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", content = "body")]
pub enum RemoteRequest {
    /// Create a session, like `POST /api/sessions`. `request_id` makes a
    /// retry of the same operation return the first call's session instead of
    /// creating a second one.
    CreateSession {
        request_id: String,
        session: Box<CreateSessionRequest>,
    },
    /// Send a message, like `POST /api/sessions/:id/messages`. `message_id`
    /// makes a retry of the same operation deliver the message only once.
    SendMessage {
        session_id: String,
        message_id: String,
        content: String,
    },
    /// Read the session status, like `GET /api/sessions/:id`.
    GetSession { session_id: String },
    /// Read session messages, like `GET /api/sessions/:id/messages`.
    GetMessages {
        session_id: String,
        #[serde(default)]
        limit: Option<u64>,
    },
    /// Terminate a session, like `POST /api/sessions/:id/terminate`.
    TerminateSession { session_id: String },
    /// Read the five model and provider settings keys for the post-pairing
    /// import dialog (#3662). The receiver answers only for a paired peer;
    /// `include_api_keys` decides whether the answer carries `apiKey` values.
    GetModelSettings { include_api_keys: bool },
    /// List the receiver's assistant configurations so the caller device can
    /// resolve a remote `configId` (#3887). Read-only; the answer carries
    /// only `id`, `name`, and `description` — never system prompts or
    /// secrets. Needs the delegation gate like every operation except the
    /// settings import.
    ListAssistants,
}

/// Response status: `ok` carries the operation result, `refused` is a
/// permission denial, `error` is an execution failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseStatus {
    Ok,
    Refused,
    Error,
}

/// One remote Session API response: a status plus a body. On `ok` the body is
/// the operation result; otherwise the body is `{"error": ...}` and a refusal
/// adds `{"code": ...}` (see [`refusal`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteResponse {
    pub status: ResponseStatus,
    pub body: serde_json::Value,
}

impl RemoteResponse {
    /// A successful response carrying the operation result.
    pub fn ok(body: serde_json::Value) -> Self {
        Self {
            status: ResponseStatus::Ok,
            body,
        }
    }

    /// A permission denial with a stable machine-readable code.
    pub fn refused(code: &str, message: impl Into<String>) -> Self {
        Self {
            status: ResponseStatus::Refused,
            body: serde_json::json!({ "code": code, "error": message.into() }),
        }
    }

    /// An execution failure (spawn error, missing session, database error).
    pub fn error(message: impl Into<String>) -> Self {
        Self {
            status: ResponseStatus::Error,
            body: serde_json::json!({ "error": message.into() }),
        }
    }

    /// The human-readable message of a refusal or error.
    pub fn error_message(&self) -> String {
        self.body
            .get("error")
            .and_then(|value| value.as_str())
            .unwrap_or("unknown error")
            .to_string()
    }

    /// The refusal code of a refusal, if present.
    pub fn error_code(&self) -> Option<String> {
        self.body
            .get("code")
            .and_then(|value| value.as_str())
            .map(str::to_string)
    }
}
