//! Shared test support for the remote Session API tests (#3659).
//!
//! [`FakeBackend`] stands in for the live agent manager: it counts operations
//! and keeps sessions in memory, while inserting real session rows into the
//! test database so the ownership column (`sessions.remote_node_id`) behaves
//! exactly as in production. The device builders mirror the #3658 service
//! test harness (migrations on a single connection, then the app-pragma file
//! connection).

use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sea_orm::{ActiveValue::Set, DatabaseConnection, EntityTrait, SqlxSqliteConnector};
use sea_orm_migration::MigratorTrait;

use crate::agent::types::CreateSessionRequest;
use crate::entity::{known_peer, session};
use crate::execution_mode::ExecutionMode;
use crate::p2p::remote_session::backend::{BackendResult, RemoteSessionBackend};
use crate::p2p::remote_session::handler::RemoteSessionContext;
use crate::p2p::service::P2pService;
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::{
    AssistantRepository, SessionRepository, SqliteAssistantRepository, SqliteSessionRepository,
};

/// Current Unix time in milliseconds.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A migrated SQLite file database in `dir`, named per device tag.
pub async fn migrated_db(dir: &Path, tag: &str) -> DatabaseConnection {
    crate::lifecycle::database::register_sqlite_vec();
    let path = dir
        .join(format!("db_{tag}.sqlite"))
        .to_string_lossy()
        .to_string();
    // SQLCipher at rest (#3789): the file may not exist yet or already be
    // encrypted — an earlier call to this helper (or the app connection
    // below) migrates it on first open, and production creates new files
    // encrypted. Mirror connect_sqlite_database: apply the resolved key
    // unless the file verifiably exists in plaintext, so re-opens of the
    // same tag migrate the encrypted file instead of failing NOTADB.
    let key = if crate::lifecycle::db_crypto::is_plaintext_sqlite_file(Path::new(&path)) {
        None
    } else {
        Some(crate::lifecycle::db_crypto::resolve_db_key().expect("resolve db key"))
    };
    // Migrations run on a single connection, as in startup: table-rebuild
    // migrations hop across pooled connections otherwise.
    let mut options =
        SqliteConnectOptions::from_str(&crate::utils::sqlite::format_sqlite_url(&path))
            .expect("sqlite url")
            .create_if_missing(true);
    if let Some(k) = &key {
        // sqlx pre-orders the `key` pragma, so the migration pool opens the
        // encrypted file exactly like connect_sqlite_database does.
        options = options.pragma("key", k.pragma_value());
    }
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .expect("migration pool");
    let migrate_db = SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
    migration::Migrator::up(&migrate_db, None)
        .await
        .expect("migrations");
    migrate_db
        .close()
        .await
        .expect("close migration connection");
    crate::lifecycle::database::connect_sqlite_with_app_pragmas(&path, false)
        .await
        .expect("file db")
}

/// A test device: its own migrated database and a P2P service bound with the
/// given remote Session API context (#3659). The caller decides whether the
/// background accept/reconnect tasks run. Relays are disabled via the #3873
/// test seam so tests never reach the n0 production relays.
pub async fn test_device(
    dir: &Path,
    tag: &str,
    remote: Option<Arc<RemoteSessionContext>>,
) -> (P2pService, DatabaseConnection) {
    let db = migrated_db(dir, tag).await;
    let key = iroh::SecretKey::generate();
    let service = P2pService::bind_with_relay_mode(
        key,
        db.clone(),
        remote,
        iroh::endpoint::RelayMode::Disabled,
    )
    .await
    .expect("bind p2p service");
    (service, db)
}

/// One-shot pairing of two devices through a ticket (the #3658 flow).
pub async fn pair(a: &P2pService, b: &P2pService) {
    let ticket = a.generate_ticket().await.unwrap();
    b.redeem_ticket(&ticket.encode().unwrap()).await.unwrap();
}

/// A receiver context over a device database: real `known_peers` and
/// sessions tables, fake operation backend.
pub async fn test_context(
    db: &DatabaseConnection,
) -> (Arc<RemoteSessionContext>, Arc<FakeBackend>) {
    // Seed the assistant row the request fixtures use, so the receiver's
    // remote assistant resolution (#3887) finds an exact id — a production
    // receiver always has assistant rows.
    SqliteAssistantRepository::new(db.clone())
        .create_assistant(
            "test-assistant".to_string(),
            "Test Assistant".to_string(),
            "{}".to_string(),
        )
        .await
        .expect("seed test assistant");
    let backend = Arc::new(FakeBackend::new(db.clone()));
    let ctx = RemoteSessionContext::new(
        SqliteKnownPeersRepository::new(db.clone()),
        db.clone(),
        Arc::new(SqliteSessionRepository::new(db.clone())) as Arc<dyn SessionRepository>,
        backend.clone(),
    );
    (ctx, backend)
}

/// Inserts a paired peer row with the given remote Session API permissions.
pub async fn insert_peer(
    db: &DatabaseConnection,
    node_id: &str,
    allow_remote_delegation: bool,
    max_execution_mode: &str,
    workspace_root: Option<&str>,
    platform: &str,
) {
    let now = now_ms();
    SqliteKnownPeersRepository::new(db.clone())
        .insert(known_peer::ActiveModel {
            node_id: Set(node_id.to_string()),
            name: Set(format!("peer {node_id}")),
            platform: Set(platform.to_string()),
            last_known_addrs: Set("[]".to_string()),
            relay_url: Set(None),
            paired_at: Set(now),
            last_seen_at: Set(now),
            allow_remote_delegation: Set(allow_remote_delegation),
            max_execution_mode: Set(max_execution_mode.to_string()),
            workspace_root: Set(workspace_root.map(str::to_string)),
        })
        .await
        .expect("insert peer");
}

/// Inserts a session row without an owning peer — a local (HTTP/UI-created)
/// session — for the parent-ownership gates (#3659).
pub async fn insert_local_session(db: &DatabaseConnection, id: &str, execution_mode: &str) {
    let now = now_ms();
    session::Entity::insert(session::ActiveModel {
        id: Set(id.to_string()),
        status: Set("idle".to_string()),
        model: Set("test-model".to_string()),
        provider: Set("test".to_string()),
        execution_mode: Set(execution_mode.to_string()),
        workspace_isolation: Set("host".to_string()),
        is_bookmarked: Set(false),
        created_at: Set(now),
        updated_at: Set(now),
        ..Default::default()
    })
    .exec(db)
    .await
    .expect("local session insert");
}

/// A minimal `CreateSessionRequest` for tests.
pub fn create_request(
    workspace_path: Option<&str>,
    execution_mode: Option<ExecutionMode>,
) -> CreateSessionRequest {
    CreateSessionRequest {
        name: None,
        assistant_id: "test-assistant".to_string(),
        model: None,
        provider: None,
        workspace_path: workspace_path.map(str::to_string),
        workspace_isolation: None,
        docker_config: None,
        execution_mode,
        request: None,
        parent_session_id: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        max_input_context: None,
    }
}

/// The fake operation backend (#3659): counts calls, keeps sessions in
/// memory, and inserts real session rows so ownership works as in production.
pub struct FakeBackend {
    db: DatabaseConnection,
    pub spawn_count: Mutex<usize>,
    pub send_count: Mutex<usize>,
    sessions: Mutex<HashMap<String, String>>,
    /// Full message objects (`role` + `content` blocks), chronological.
    pub messages: Mutex<Vec<(String, serde_json::Value)>>,
    pub terminated: Mutex<Vec<String>>,
    /// The `assistant_id` the last `create_session` call carried, after the
    /// receiver's name resolution (#3887).
    pub last_assistant_id: Mutex<Option<String>>,
}

impl FakeBackend {
    pub fn new(db: DatabaseConnection) -> Self {
        Self {
            db,
            spawn_count: Mutex::new(0),
            send_count: Mutex::new(0),
            sessions: Mutex::new(HashMap::new()),
            messages: Mutex::new(Vec::new()),
            terminated: Mutex::new(Vec::new()),
            last_assistant_id: Mutex::new(None),
        }
    }

    /// The stored owner of a session row, if any.
    pub async fn stored_owner(&self, session_id: &str) -> Option<String> {
        session::Entity::find_by_id(session_id)
            .one(&self.db)
            .await
            .expect("session lookup")
            .and_then(|model| model.remote_node_id)
    }

    /// Seeds an assistant reply so remote `checkSession` output mapping has
    /// something to extract (#3661 review G1.2).
    pub fn seed_assistant_reply(&self, session_id: &str, text: &str) {
        self.messages.lock().unwrap().push((
            session_id.to_string(),
            serde_json::json!({
                "role": "assistant",
                "content": [{ "type": "text", "text": text }],
            }),
        ));
    }
}

#[async_trait::async_trait]
impl RemoteSessionBackend for FakeBackend {
    async fn create_session(&self, request: &CreateSessionRequest) -> BackendResult {
        *self.last_assistant_id.lock().unwrap() = Some(request.assistant_id.clone());
        let id = uuid::Uuid::new_v4().to_string();
        let now = now_ms();
        // A real session row: the handler resolves and owns it exactly as in
        // production.
        session::Entity::insert(session::ActiveModel {
            id: Set(id.clone()),
            name: Set(Some("fake remote session".to_string())),
            status: Set("idle".to_string()),
            model: Set("test-model".to_string()),
            provider: Set("test".to_string()),
            execution_mode: Set(request
                .execution_mode
                .unwrap_or(ExecutionMode::Normal)
                .as_str()
                .to_string()),
            workspace_isolation: Set("host".to_string()),
            is_bookmarked: Set(false),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        })
        .exec(&self.db)
        .await
        .expect("fake session insert");

        *self.spawn_count.lock().unwrap() += 1;
        self.sessions
            .lock()
            .unwrap()
            .insert(id.clone(), "idle".to_string());
        // The full `CreateSessionResponse` shape: the client deserializes the
        // body into that type, so every field must be present.
        Ok(serde_json::json!({
            "id": id,
            "name": "fake remote session",
            "status": "idle",
            "parentSessionId": null,
            "lineageId": id,
            "depth": 0,
            "maxDepth": null,
            "maxFanout": null,
            "orgId": null,
            "orgName": null,
            "orgRootSessionId": null,
        }))
    }

    async fn send_message(&self, session_id: &str, content: &str) -> BackendResult {
        if !self.sessions.lock().unwrap().contains_key(session_id) {
            return Err(format!("Session not found: {session_id}"));
        }
        *self.send_count.lock().unwrap() += 1;
        self.messages.lock().unwrap().push((
            session_id.to_string(),
            serde_json::json!({
                "role": "user",
                "content": [{ "type": "text", "text": content }],
            }),
        ));
        Ok(serde_json::json!({
            "id": uuid::Uuid::new_v4().to_string(),
            "status": "queued",
        }))
    }

    async fn get_session(&self, session_id: &str) -> BackendResult {
        let status = self
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .ok_or_else(|| format!("Session not found: {session_id}"))?;
        Ok(serde_json::json!({
            "id": session_id,
            "status": status,
            "pendingApprovals": [],
        }))
    }

    async fn get_messages(&self, session_id: &str, _limit: Option<u64>) -> BackendResult {
        if !self.sessions.lock().unwrap().contains_key(session_id) {
            return Err(format!("Session not found: {session_id}"));
        }
        let messages: Vec<_> = self
            .messages
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| id == session_id)
            // The real backend orders messages newest-first (rowid DESC),
            // and consumers such as `latest_session_output` rely on that.
            .rev()
            .map(|(_, message)| message.clone())
            .collect();
        Ok(serde_json::json!({ "messages": messages }))
    }

    async fn terminate_session(&self, session_id: &str) -> BackendResult {
        self.sessions.lock().unwrap().remove(session_id);
        self.terminated.lock().unwrap().push(session_id.to_string());
        Ok(serde_json::json!({ "success": true }))
    }
}
