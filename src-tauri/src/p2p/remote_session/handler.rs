//! Receiving side of the remote Session API (#3659).
//!
//! [`RemoteSessionContext`] holds the permission store (the `known_peers`
//! repository), the session database, and the operation backend. Every
//! request passes the default-deny gates — the peer must still be paired, its
//! `allow_remote_delegation` switch must be on, and per-session operations
//! only reach sessions the calling peer created. `request_id` / `message_id`
//! retries return the first call's response from an in-memory record instead
//! of executing twice.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use iroh::endpoint::Connection;
use sea_orm::sea_query::Expr;
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde_json::{json, Value};
use tokio::time::timeout;

use crate::agent::types::CreateSessionRequest;
use crate::entity::{known_peer, session};
use crate::execution_mode::ExecutionMode;
use crate::p2p::remote_session::backend::{BackendResult, ManagerBackend, RemoteSessionBackend};
use crate::p2p::remote_session::protocol::{refusal, RemoteRequest, RemoteResponse};
use crate::p2p::remote_session::REMOTE_READ_TIMEOUT;
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::{
    AssistantRepository, SessionRepository, SqliteAssistantRepository, SqliteSessionRepository,
    SqliteSettingsRepository,
};
use crate::server::handlers::helpers::resolve_session_ref_in;

/// How long a sender waits for the caller to close the connection after the
/// response was sent (the pairing protocol's close discipline).
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Upper bound for one request message on the wire.
const MAX_REQUEST_BYTES: usize = crate::server::routes::SESSION_API_JSON_BODY_LIMIT as usize;
/// Idempotency records expire after this long (#3659).
const IDEMPOTENCY_TTL: Duration = Duration::from_secs(60 * 60);
/// The idempotency map is pruned once it grows past this many entries.
const IDEMPOTENCY_MAX_ENTRIES: usize = 4096;

/// The shared state of one receiving device (#3659). One instance per
/// [`P2pService`](crate::p2p::P2pService), cloned into every connection task.
pub struct RemoteSessionContext {
    peers: SqliteKnownPeersRepository,
    db: DatabaseConnection,
    sessions: Arc<dyn SessionRepository>,
    backend: Arc<dyn RemoteSessionBackend>,
    idempotency: Mutex<IdempotencyStore>,
}

impl RemoteSessionContext {
    /// Builds a context from the peer repository, the session database, and
    /// the operation backend (the testable seam).
    pub fn new(
        peers: SqliteKnownPeersRepository,
        db: DatabaseConnection,
        sessions: Arc<dyn SessionRepository>,
        backend: Arc<dyn RemoteSessionBackend>,
    ) -> Arc<Self> {
        Arc::new(Self {
            peers,
            db,
            sessions,
            backend,
            idempotency: Mutex::new(IdempotencyStore::default()),
        })
    }

    /// The production context: permissions from `known_peers`, ownership and
    /// references from the session database, operations through the live
    /// [`AgentSessionManager`](crate::agent::AgentSessionManager). Returns
    /// `None` while no manager is initialized — the remote API then stays
    /// closed (default-deny) instead of running operations without one.
    pub fn production(db: DatabaseConnection) -> Option<Arc<Self>> {
        let manager = crate::state::try_get_channel_dispatch_agent()?.clone();
        Some(Self::new(
            SqliteKnownPeersRepository::new(db.clone()),
            db.clone(),
            Arc::new(SqliteSessionRepository::new(db)) as Arc<dyn SessionRepository>,
            Arc::new(ManagerBackend::new(Arc::new(manager))),
        ))
    }

    /// Handles one request from `peer` (the authenticated connection node ID).
    ///
    /// Gate order: paired → delegation on → per-operation rules. The peer ID
    /// always comes from the connection, never from the request body.
    pub async fn handle_request(&self, request: &RemoteRequest, peer: &str) -> RemoteResponse {
        // Default-deny gate: a revoked (deleted) peer is not paired, and a
        // peer with delegation off gets nothing.
        let peer_model = match self.peers.get(peer).await {
            Ok(Some(peer_model)) => peer_model,
            Ok(None) => {
                return RemoteResponse::refused(
                    refusal::PEER_NOT_PAIRED,
                    format!("peer {peer} is not paired"),
                )
            }
            Err(error) => {
                return RemoteResponse::error(format!("peer lookup failed: {error}"));
            }
        };
        // Model settings import (#3662): pairing is the only gate — reading
        // the five settings keys runs no remote operation, and the user
        // explicitly chose to import from this peer. Every other request
        // needs the delegation switch on top of pairing.
        if let RemoteRequest::GetModelSettings { include_api_keys } = request {
            return self.handle_get_model_settings(*include_api_keys).await;
        }
        if !peer_model.allow_remote_delegation {
            return RemoteResponse::refused(
                refusal::DELEGATION_DISABLED,
                "remote delegation is disabled for this peer",
            );
        }

        match request {
            RemoteRequest::GetModelSettings { .. } => RemoteResponse::error(
                "GetModelSettings must be dispatched before the delegation gate",
            ),
            RemoteRequest::CreateSession {
                request_id,
                session,
            } => {
                self.handle_create_session(peer, &peer_model, request_id, session)
                    .await
            }
            RemoteRequest::SendMessage {
                session_id,
                message_id,
                content,
            } => {
                self.handle_send_message(peer, session_id, message_id, content)
                    .await
            }
            RemoteRequest::GetSession { session_id } => {
                match self.resolve_owned_session(peer, session_id).await {
                    Ok(session_id) => {
                        map_backend_result(self.backend.get_session(&session_id).await)
                    }
                    Err(response) => response,
                }
            }
            RemoteRequest::GetMessages { session_id, limit } => {
                let limit = *limit;
                match self.resolve_owned_session(peer, session_id).await {
                    Ok(session_id) => {
                        map_backend_result(self.backend.get_messages(&session_id, limit).await)
                    }
                    Err(response) => response,
                }
            }
            RemoteRequest::TerminateSession { session_id } => {
                match self.resolve_owned_session(peer, session_id).await {
                    Ok(session_id) => {
                        map_backend_result(self.backend.terminate_session(&session_id).await)
                    }
                    Err(response) => response,
                }
            }
            RemoteRequest::ListAssistants => self.handle_list_assistants().await,
        }
    }

    /// `get_model_settings` (#3662): the five model and provider settings
    /// keys, with every `apiKey` field removed when the caller did not ask
    /// for keys. The answer body is never logged.
    async fn handle_get_model_settings(&self, include_api_keys: bool) -> RemoteResponse {
        let settings = SqliteSettingsRepository::new(self.db.clone());
        match crate::p2p::model_settings_import::collect_model_settings(&settings, include_api_keys)
            .await
        {
            Ok(body) => RemoteResponse::ok(body),
            Err(error) => RemoteResponse::error(error),
        }
    }

    /// `create_session`: mode ceiling, workspace root, idempotent spawn, and
    /// the ownership record (#3659).
    async fn handle_create_session(
        &self,
        peer: &str,
        peer_model: &known_peer::Model,
        request_id: &str,
        session: &CreateSessionRequest,
    ) -> RemoteResponse {
        let key = format!("{peer}|create|{request_id}");
        if let Some(cached) = self.idempotency_lock().get(&key) {
            return cached;
        }

        // Mode ceiling: the requested mode (default `normal`) must not exceed
        // the peer's maximum.
        let requested = session.execution_mode.unwrap_or(ExecutionMode::Normal);
        let maximum = ExecutionMode::from_db(&peer_model.max_execution_mode);
        if requested.rank() > maximum.rank() {
            return RemoteResponse::refused(
                refusal::MODE_EXCEEDS_MAXIMUM,
                format!(
                    "execution mode {} exceeds the peer maximum {}",
                    requested.as_str(),
                    maximum.as_str()
                ),
            );
        }

        // Workspace root: a requested path must lie inside the peer's limit.
        // A session without `workspace_path` uses the assistant's own
        // (receiver-chosen) workspace, which the root does not restrict.
        if let Some(root) = peer_model.workspace_root.as_deref() {
            if let Some(path) = session.workspace_path.as_deref() {
                if !workspace_within(root, path) {
                    return RemoteResponse::refused(
                        refusal::WORKSPACE_OUTSIDE_ROOT,
                        format!("workspace path {path} is outside the peer workspace root {root}"),
                    );
                }
            }
        }

        // Parent lineage: the requested parent must be a session the calling
        // peer created — a local or foreign parent is refused — and when the
        // request leaves `execution_mode` unset the spawn path inherits the
        // parent's mode, which must still fit the peer's ceiling (#3659).
        if let Some(parent_ref) = session.parent_session_id.as_deref() {
            let parent_id = match self.resolve_owned_session(peer, parent_ref).await {
                Ok(parent_id) => parent_id,
                Err(response) => return response,
            };
            if session.execution_mode.is_none() {
                let parent = match session::Entity::find_by_id(&parent_id).one(&self.db).await {
                    Ok(Some(parent)) => parent,
                    Ok(None) => {
                        return RemoteResponse::refused(
                            refusal::SESSION_NOT_FOUND,
                            format!("parent session {parent_ref} no longer exists"),
                        );
                    }
                    Err(error) => {
                        return RemoteResponse::error(format!("parent lookup failed: {error}"));
                    }
                };
                let inherited = ExecutionMode::from_db(&parent.execution_mode);
                if inherited.rank() > maximum.rank() {
                    return RemoteResponse::refused(
                        refusal::MODE_EXCEEDS_MAXIMUM,
                        format!(
                            "parent session mode {} exceeds the peer maximum {}",
                            inherited.as_str(),
                            maximum.as_str()
                        ),
                    );
                }
            }
        }

        // Remote assistant resolution (#3887): the caller device cannot know
        // the receiver's per-device assistant UUIDs (default assistants get
        // a random UUID per device), so a value that is not an exact id must
        // be the exact name of exactly one assistant.
        let mut resolved_session = session.clone();
        match self
            .resolve_remote_assistant_id(&session.assistant_id)
            .await
        {
            Ok(resolved) => resolved_session.assistant_id = resolved,
            Err(response) => return response,
        }

        let body = match self.backend.create_session(&resolved_session).await {
            Ok(body) => body,
            Err(error) => return RemoteResponse::error(error),
        };

        // Record ownership: the response carries the display id (HTTP parity),
        // the ownership column stores the resolved storage id.
        let Some(display_id) = body.get("id").and_then(|value| value.as_str()) else {
            return RemoteResponse::error("session backend returned no id");
        };
        let storage_id = match resolve_session_ref_in(self.sessions.as_ref(), display_id).await {
            Ok(storage_id) => storage_id,
            Err((_, error)) => {
                return RemoteResponse::error(format!(
                    "created session id did not resolve: {error}"
                ))
            }
        };
        if let Err(error) = set_session_remote_owner(&self.db, &storage_id, peer).await {
            return RemoteResponse::error(format!("failed to record session ownership: {error}"));
        }

        let response = RemoteResponse::ok(body);
        self.idempotency_lock().insert(key, response.clone());
        response
    }

    /// `list_assistants` (#3887): minimal public metadata for every
    /// assistant row so the caller device can resolve a remote `configId`.
    /// System prompts and other config fields never leave the receiver.
    async fn handle_list_assistants(&self) -> RemoteResponse {
        let repo = SqliteAssistantRepository::new(self.db.clone());
        match repo.list_assistants().await {
            Ok(assistants) => {
                let items: Vec<Value> = assistants
                    .iter()
                    .map(|assistant| {
                        let config: Value =
                            serde_json::from_str(&assistant.config).unwrap_or(Value::Null);
                        json!({
                            "id": assistant.id,
                            "name": assistant.name,
                            "description": config
                                .get("description")
                                .and_then(Value::as_str)
                                .unwrap_or(""),
                        })
                    })
                    .collect();
                RemoteResponse::ok(json!({ "assistants": items }))
            }
            Err(error) => RemoteResponse::error(format!("assistant lookup failed: {error}")),
        }
    }

    /// Resolve a remote `assistant_id` (#3887): an exact id wins; otherwise
    /// the value must be the exact name of exactly one assistant. Keeping
    /// the `Assistant not found` prefix preserves the caller's guided-error
    /// mapping across the wire.
    async fn resolve_remote_assistant_id(&self, requested: &str) -> Result<String, RemoteResponse> {
        let repo = SqliteAssistantRepository::new(self.db.clone());
        let exact = repo
            .get_assistant(requested)
            .await
            .map_err(|error| RemoteResponse::error(format!("assistant lookup failed: {error}")))?;
        if exact.is_some() {
            return Ok(requested.to_string());
        }
        let matches: Vec<String> = repo
            .list_assistants()
            .await
            .map_err(|error| RemoteResponse::error(format!("assistant lookup failed: {error}")))?
            .into_iter()
            .filter(|assistant| assistant.name == requested)
            .map(|assistant| assistant.id)
            .collect();
        match matches.len() {
            1 => Ok(matches
                .into_iter()
                .next()
                .expect("one name match is exactly one id")),
            0 => Err(RemoteResponse::error(format!(
                "Assistant not found: {requested}"
            ))),
            count => Err(RemoteResponse::error(format!(
                "Assistant name '{requested}' matches {count} assistants on this device; pass a unique name or an assistant id"
            ))),
        }
    }

    /// `send_message`: ownership, then idempotent delivery (#3659).
    async fn handle_send_message(
        &self,
        peer: &str,
        session_ref: &str,
        message_id: &str,
        content: &str,
    ) -> RemoteResponse {
        let session_id = match self.resolve_owned_session(peer, session_ref).await {
            Ok(session_id) => session_id,
            Err(response) => return response,
        };
        // Keyed on the resolved storage id, so a retry that uses a different
        // alias (the legacy short form) for the same session still hits the
        // cache and delivers exactly once.
        let key = format!("{peer}|send|{session_id}|{message_id}");
        if let Some(cached) = self.idempotency_lock().get(&key) {
            return cached;
        }
        match self.backend.send_message(&session_id, content).await {
            Ok(body) => {
                let response = RemoteResponse::ok(body);
                self.idempotency_lock().insert(key, response.clone());
                response
            }
            Err(error) => RemoteResponse::error(error),
        }
    }

    /// Resolves a caller session reference to the storage id and refuses
    /// every session the calling peer did not create (#3659).
    async fn resolve_owned_session(
        &self,
        peer: &str,
        session_ref: &str,
    ) -> Result<String, RemoteResponse> {
        let session_id = resolve_session_ref_in(self.sessions.as_ref(), session_ref)
            .await
            .map_err(|(_, error)| RemoteResponse::refused(refusal::SESSION_NOT_FOUND, error))?;
        let owner = session::Entity::find_by_id(&session_id)
            .one(&self.db)
            .await
            .map_err(|error| RemoteResponse::error(format!("session lookup failed: {error}")))?;
        match owner.and_then(|model| model.remote_node_id) {
            Some(owner) if owner == peer => Ok(session_id),
            _ => Err(RemoteResponse::refused(
                refusal::NOT_SESSION_OWNER,
                "this session was not created by the calling peer",
            )),
        }
    }

    fn idempotency_lock(&self) -> std::sync::MutexGuard<'_, IdempotencyStore> {
        self.idempotency
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Maps a backend operation result to the wire response (#3659).
fn map_backend_result(result: BackendResult) -> RemoteResponse {
    match result {
        Ok(body) => RemoteResponse::ok(body),
        Err(error) => RemoteResponse::error(error),
    }
}

/// Serves one remote Session API connection: reads the single request,
/// handles it, and writes the single response (#3659).
pub async fn serve_connection(conn: Connection, ctx: Arc<RemoteSessionContext>) -> Result<()> {
    let peer = conn.remote_id().to_string();
    let (mut send, mut recv) = timeout(REMOTE_READ_TIMEOUT, conn.accept_bi())
        .await
        .context("remote api accept_bi timed out")?
        .context("remote api accept_bi failed")?;
    let bytes = timeout(REMOTE_READ_TIMEOUT, recv.read_to_end(MAX_REQUEST_BYTES))
        .await
        .context("remote api request read timed out")?
        .context("remote api request read failed")?;
    let request: RemoteRequest =
        serde_json::from_slice(&bytes).context("remote api request invalid")?;

    let response = ctx.handle_request(&request, &peer).await;
    let out = serde_json::to_vec(&response).context("remote api response serialize failed")?;
    send.write_all(&out)
        .await
        .context("remote api response write failed")?;
    send.finish().context("remote api response finish failed")?;
    // The caller closes the connection after reading the response (the same
    // close discipline as the pairing protocol).
    let _ = timeout(CLOSE_WAIT, conn.closed()).await;
    Ok(())
}

/// Whether `path` lies inside `root` (or is the root itself). Both paths are
/// canonicalized, so `..` segments and symlinks cannot escape; a path that
/// cannot be canonicalized (missing or unreadable) is refused — default-deny.
fn workspace_within(root: &str, path: &str) -> bool {
    match (
        Path::new(root).canonicalize(),
        Path::new(path).canonicalize(),
    ) {
        (Ok(root), Ok(path)) => path.starts_with(root),
        _ => false,
    }
}

/// Records the peer that created a session (#3659). Written only here;
/// `upsert_session` never touches the column.
async fn set_session_remote_owner(
    db: &DatabaseConnection,
    session_id: &str,
    node_id: &str,
) -> Result<(), sea_orm::DbErr> {
    session::Entity::update_many()
        .col_expr(
            session::Column::RemoteNodeId,
            Expr::value(node_id.to_string()),
        )
        .filter(session::Column::Id.eq(session_id))
        .exec(db)
        .await?;
    Ok(())
}

#[derive(Clone)]
struct CachedResponse {
    stored_at: Instant,
    response: RemoteResponse,
}

/// In-memory idempotency records (#3659): `(peer, request_id)` and
/// `(peer, session, message_id)` keys bound to the first response. Records
/// live in memory only — a retry after a receiver restart is rare, and a
/// re-executed create/send is the safe fallback. Bounded: entries expire
/// after [`IDEMPOTENCY_TTL`], and the map is pruned when it grows past
/// [`IDEMPOTENCY_MAX_ENTRIES`].
#[derive(Default)]
struct IdempotencyStore {
    entries: HashMap<String, CachedResponse>,
}

impl IdempotencyStore {
    fn get(&self, key: &str) -> Option<RemoteResponse> {
        self.entries
            .get(key)
            .filter(|cached| cached.stored_at.elapsed() < IDEMPOTENCY_TTL)
            .map(|cached| cached.response.clone())
    }

    fn insert(&mut self, key: String, response: RemoteResponse) {
        if self.entries.len() >= IDEMPOTENCY_MAX_ENTRIES {
            self.entries
                .retain(|_, cached| cached.stored_at.elapsed() < IDEMPOTENCY_TTL);
        }
        self.entries.insert(
            key,
            CachedResponse {
                stored_at: Instant::now(),
                response,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_within_accepts_inside_and_root_but_refuses_outside() {
        let dir = std::env::temp_dir().join(format!("libragent_ws_test_{}", uuid::Uuid::new_v4()));
        let inner = dir.join("project");
        std::fs::create_dir_all(&inner).unwrap();
        let root = dir.to_str().unwrap().to_string();

        assert!(workspace_within(&root, &inner.to_string_lossy()));
        assert!(workspace_within(&root, &root));
        // An existing directory outside the root is refused on every OS.
        let outside =
            std::env::temp_dir().join(format!("libragent_ws_outside_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&outside).unwrap();
        assert!(!workspace_within(&root, &outside.to_string_lossy()));
        // A missing path cannot be canonicalized and is refused.
        assert!(!workspace_within(&root, "/definitely/not/here"));
        // `..` segments cannot escape the root.
        let escaping = dir.join("..");
        assert!(!workspace_within(&root, &escaping.to_string_lossy()));

        let _ = std::fs::remove_dir_all(&outside);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn execution_mode_rank_orders_normal_below_unsafe() {
        assert!(ExecutionMode::Normal.rank() < ExecutionMode::Yolo.rank());
        assert!(ExecutionMode::Yolo.rank() < ExecutionMode::Unsafe.rank());
    }
}
