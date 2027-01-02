//! Tests for the remote Session API (#3659).
//!
//! Handler-level tests exercise the gate and idempotency logic directly; the
//! wire-level tests run two real iroh endpoints in this process and drive the
//! public `RemoteSessionClient`. Together they cover the issue's scenarios:
//!
//! 1. retried create returns the same session (spawned once),
//! 2. retried send delivers exactly one message,
//! 3. delegation-off / mode-over-max / workspace-outside-root refusals,
//! 4. mode equal to the maximum is allowed,
//! 5. a peer cannot touch another peer's sessions,
//! 6. an unknown session is refused,
//! 7. a deleted peer is refused (handler + wire),
//! 8. a session survives a connection drop; a lost response is retried with
//!    the same idempotency key and does not double-spawn.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;

use crate::agent::types::CreateSessionRequest;
use crate::execution_mode::ExecutionMode;
use crate::p2p::remote_session::client::{PeerTransport, RemoteCallError, RemoteSessionClient};
use crate::p2p::remote_session::protocol::{refusal, RemoteRequest, ResponseStatus};
use crate::p2p::remote_session::testing::{
    create_request, insert_local_session, insert_peer, migrated_db, pair, test_context,
    test_device, FakeBackend,
};
use crate::p2p::service::P2pService;
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::repositories::{AssistantRepository, SqliteAssistantRepository};

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "libragent_remote_test_{tag}_{}",
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

fn assert_refused(response: &crate::p2p::remote_session::protocol::RemoteResponse, code: &str) {
    assert_eq!(response.status, ResponseStatus::Refused);
    assert_eq!(response.error_code().as_deref(), Some(code));
}

fn create(request_id: &str, workspace: Option<&str>, mode: Option<ExecutionMode>) -> RemoteRequest {
    RemoteRequest::CreateSession {
        request_id: request_id.to_string(),
        session: Box::new(create_request(workspace, mode)),
    }
}

// ---------------------------------------------------------------------------
// Handler-level tests (no wire)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn retried_create_session_returns_the_first_session_and_spawns_once() {
    let dir = temp_dir("idem_create").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let request = create("req-1", None, None);
    let first = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(first.status, ResponseStatus::Ok);
    let id = first.body["id"].as_str().expect("session id").to_string();

    // The retry (same request_id) must return the same session.
    let second = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(second.status, ResponseStatus::Ok);
    assert_eq!(second.body, first.body);
    assert_eq!(second.body["id"].as_str(), Some(id.as_str()));
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);

    // The session is owned by the creating peer in the database.
    assert_eq!(backend.stored_owner(&id).await.as_deref(), Some("peer-b"));
    cleanup(&dir);
}

#[tokio::test]
async fn a_different_request_id_creates_a_different_session() {
    let dir = temp_dir("idem_create_two").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let first = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    let second = ctx
        .handle_request(&create("req-2", None, None), "peer-b")
        .await;
    assert_ne!(first.body["id"], second.body["id"]);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 2);
    cleanup(&dir);
}

#[tokio::test]
async fn retried_send_message_delivers_exactly_one_message() {
    let dir = temp_dir("idem_send").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let created = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    let session_id = created.body["id"].as_str().expect("session id").to_string();

    let request = RemoteRequest::SendMessage {
        session_id: session_id.clone(),
        message_id: "msg-1".to_string(),
        content: "hello".to_string(),
    };
    let first = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(first.status, ResponseStatus::Ok);
    let second = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(second.status, ResponseStatus::Ok);
    assert_eq!(second.body, first.body);
    assert_eq!(*backend.send_count.lock().unwrap(), 1);
    assert_eq!(backend.messages.lock().unwrap().len(), 1);
    cleanup(&dir);
}

#[tokio::test]
async fn peer_with_delegation_disabled_is_refused() {
    let dir = temp_dir("delegation_off").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", false, "yolo", None, "linux").await;

    let response = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    assert_refused(&response, refusal::DELEGATION_DISABLED);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 0);
    cleanup(&dir);
}

#[tokio::test]
async fn mode_above_the_peer_maximum_is_refused_and_equal_is_allowed() {
    let dir = temp_dir("mode_cap").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "normal", None, "linux").await;

    // Yolo exceeds the peer's maximum.
    let response = ctx
        .handle_request(&create("req-1", None, Some(ExecutionMode::Yolo)), "peer-b")
        .await;
    assert_refused(&response, refusal::MODE_EXCEEDS_MAXIMUM);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 0);

    // Equal to the maximum is allowed.
    let ok = ctx
        .handle_request(
            &create("req-2", None, Some(ExecutionMode::Normal)),
            "peer-b",
        )
        .await;
    assert_eq!(ok.status, ResponseStatus::Ok);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);

    // A higher peer maximum raises the ceiling.
    let db2 = migrated_db(&dir, "recv2").await;
    let (ctx2, backend2) = test_context(&db2).await;
    insert_peer(&db2, "peer-b", true, "yolo", None, "linux").await;
    let ok2 = ctx2
        .handle_request(&create("req-3", None, Some(ExecutionMode::Yolo)), "peer-b")
        .await;
    assert_eq!(ok2.status, ResponseStatus::Ok);
    assert_eq!(*backend2.spawn_count.lock().unwrap(), 1);
    cleanup(&dir);
}

#[tokio::test]
async fn workspace_path_outside_the_peer_root_is_refused() {
    let dir = temp_dir("workspace_root").await;
    let root = dir.join("root");
    let outside = dir.join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let root_str = root.to_string_lossy().to_string();
    let outside_str = outside.to_string_lossy().to_string();

    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", Some(&root_str), "linux").await;

    let response = ctx
        .handle_request(&create("req-1", Some(&outside_str), None), "peer-b")
        .await;
    assert_refused(&response, refusal::WORKSPACE_OUTSIDE_ROOT);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 0);

    // A path inside the root is allowed.
    let ok = ctx
        .handle_request(&create("req-2", Some(&root_str), None), "peer-b")
        .await;
    assert_eq!(ok.status, ResponseStatus::Ok);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);
    cleanup(&dir);
}

#[tokio::test]
async fn a_deleted_peer_is_refused() {
    let dir = temp_dir("deleted_peer").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let ok = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    assert_eq!(ok.status, ResponseStatus::Ok);

    SqliteKnownPeersRepository::new(db.clone())
        .delete("peer-b")
        .await
        .unwrap();
    let response = ctx
        .handle_request(&create("req-2", None, None), "peer-b")
        .await;
    assert_refused(&response, refusal::PEER_NOT_PAIRED);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);
    cleanup(&dir);
}

#[tokio::test]
async fn a_peer_cannot_touch_another_peers_session() {
    let dir = temp_dir("ownership").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;
    insert_peer(&db, "peer-c", true, "yolo", None, "linux").await;

    let created = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    let session_id = created.body["id"].as_str().expect("session id").to_string();

    for request in [
        RemoteRequest::GetSession {
            session_id: session_id.clone(),
        },
        RemoteRequest::GetMessages {
            session_id: session_id.clone(),
            limit: None,
        },
        RemoteRequest::SendMessage {
            session_id: session_id.clone(),
            message_id: "msg-x".to_string(),
            content: "intruder".to_string(),
        },
        RemoteRequest::TerminateSession {
            session_id: session_id.clone(),
        },
    ] {
        let response = ctx.handle_request(&request, "peer-c").await;
        assert_refused(&response, refusal::NOT_SESSION_OWNER);
    }
    assert_eq!(*backend.send_count.lock().unwrap(), 0);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);

    // The owner itself can use the session.
    let ok = ctx
        .handle_request(
            &RemoteRequest::GetSession {
                session_id: session_id.clone(),
            },
            "peer-b",
        )
        .await;
    assert_eq!(ok.status, ResponseStatus::Ok);
    cleanup(&dir);
}

#[tokio::test]
async fn an_unknown_session_reference_is_refused() {
    let dir = temp_dir("unknown_session").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, _backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let response = ctx
        .handle_request(
            &RemoteRequest::GetSession {
                session_id: "no-such-session".to_string(),
            },
            "peer-b",
        )
        .await;
    assert_refused(&response, refusal::SESSION_NOT_FOUND);
    cleanup(&dir);
}

#[tokio::test]
async fn a_parent_session_owned_by_another_peer_or_locally_is_refused() {
    let dir = temp_dir("parent_ownership").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;
    insert_peer(&db, "peer-c", true, "yolo", None, "linux").await;

    // A session created by peer b.
    let created = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    assert_eq!(created.status, ResponseStatus::Ok);
    let parent_id = created.body["id"].as_str().expect("parent id").to_string();

    // Peer c cannot attach its session to b's session.
    let request = RemoteRequest::CreateSession {
        request_id: "req-2".to_string(),
        session: Box::new(CreateSessionRequest {
            parent_session_id: Some(parent_id.clone()),
            ..create_request(None, None)
        }),
    };
    let refused = ctx.handle_request(&request, "peer-c").await;
    assert_refused(&refused, refusal::NOT_SESSION_OWNER);

    // A local session (no owning peer) is refused the same way.
    insert_local_session(&db, "local-session", "normal").await;
    let request = RemoteRequest::CreateSession {
        request_id: "req-3".to_string(),
        session: Box::new(CreateSessionRequest {
            parent_session_id: Some("local-session".to_string()),
            ..create_request(None, None)
        }),
    };
    let refused = ctx.handle_request(&request, "peer-b").await;
    assert_refused(&refused, refusal::NOT_SESSION_OWNER);

    // The owner may use its own session as a parent.
    let request = RemoteRequest::CreateSession {
        request_id: "req-4".to_string(),
        session: Box::new(CreateSessionRequest {
            parent_session_id: Some(parent_id),
            ..create_request(None, None)
        }),
    };
    let ok = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(ok.status, ResponseStatus::Ok);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 2);
    cleanup(&dir);
}

#[tokio::test]
async fn an_unset_mode_inheriting_a_parent_above_the_ceiling_is_refused() {
    let dir = temp_dir("parent_mode").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    // The peer starts with a yolo ceiling and creates a yolo parent.
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;
    let parent = ctx
        .handle_request(&create("req-1", None, Some(ExecutionMode::Yolo)), "peer-b")
        .await;
    assert_eq!(parent.status, ResponseStatus::Ok);
    let parent_id = parent.body["id"].as_str().expect("parent id").to_string();

    // The ceiling is lowered; an unset mode now inherits yolo via the parent.
    SqliteKnownPeersRepository::new(db.clone())
        .update_permissions("peer-b", true, "normal", None)
        .await
        .unwrap();
    let request = RemoteRequest::CreateSession {
        request_id: "req-2".to_string(),
        session: Box::new(CreateSessionRequest {
            parent_session_id: Some(parent_id.clone()),
            ..create_request(None, None)
        }),
    };
    let refused = ctx.handle_request(&request, "peer-b").await;
    assert_refused(&refused, refusal::MODE_EXCEEDS_MAXIMUM);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 1);

    // An explicit mode within the ceiling is fine with the same parent.
    let request = RemoteRequest::CreateSession {
        request_id: "req-3".to_string(),
        session: Box::new(CreateSessionRequest {
            parent_session_id: Some(parent_id),
            execution_mode: Some(ExecutionMode::Normal),
            ..create_request(None, None)
        }),
    };
    let ok = ctx.handle_request(&request, "peer-b").await;
    assert_eq!(ok.status, ResponseStatus::Ok);
    assert_eq!(*backend.spawn_count.lock().unwrap(), 2);
    cleanup(&dir);
}

#[tokio::test]
async fn a_send_retry_under_a_different_alias_delivers_once() {
    let dir = temp_dir("alias_send").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;

    let created = ctx
        .handle_request(&create("req-1", None, None), "peer-b")
        .await;
    let session_id = created.body["id"].as_str().expect("session id").to_string();
    // The legacy short form (last 10 chars) resolves to the same session.
    let alias = &session_id[session_id.len() - 10..];

    let first = ctx
        .handle_request(
            &RemoteRequest::SendMessage {
                session_id: session_id.clone(),
                message_id: "msg-1".to_string(),
                content: "hello".to_string(),
            },
            "peer-b",
        )
        .await;
    assert_eq!(first.status, ResponseStatus::Ok);

    // The retry uses a different alias but the same message_id: the cache is
    // keyed on the resolved storage id, so it must still hit.
    let second = ctx
        .handle_request(
            &RemoteRequest::SendMessage {
                session_id: alias.to_string(),
                message_id: "msg-1".to_string(),
                content: "hello".to_string(),
            },
            "peer-b",
        )
        .await;
    assert_eq!(second.status, ResponseStatus::Ok);
    assert_eq!(second.body, first.body);
    assert_eq!(*backend.send_count.lock().unwrap(), 1);
    assert_eq!(backend.messages.lock().unwrap().len(), 1);
    cleanup(&dir);
}

// ---------------------------------------------------------------------------
// Wire-level tests (two real endpoints in one process)
// ---------------------------------------------------------------------------

/// Two paired devices, `a` the caller (no receiver context) and `b` the
/// receiver serving the remote Session API over `ctx`.
struct Wire {
    dir: PathBuf,
    a: P2pService,
    b: P2pService,
    db_b: sea_orm::DatabaseConnection,
    backend_b: Arc<FakeBackend>,
}

async fn wire(tag: &str) -> Wire {
    let dir = temp_dir(tag).await;
    let db_b = migrated_db(&dir, "b").await;
    let (ctx_b, backend_b) = test_context(&db_b).await;
    let (b, _) = test_device(&dir, "b", Some(ctx_b)).await;
    let (a, _) = test_device(&dir, "a", None).await;
    a.spawn_background();
    b.spawn_background();
    pair(&a, &b).await;
    SqliteKnownPeersRepository::new(db_b.clone())
        .update_permissions(a.node_id(), true, "yolo", None)
        .await
        .unwrap();
    Wire {
        dir,
        a,
        b,
        db_b,
        backend_b,
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        cleanup(&self.dir);
    }
}

#[tokio::test]
async fn remote_session_survives_connection_close_and_stays_readable() {
    let wire = wire("survive").await;
    let client = wire.a.remote_client();

    // Every client call is a fresh connection; the session must survive them.
    let created = client
        .create_session(wire.b.node_id(), create_request(None, None))
        .await
        .expect("create over the wire");
    let status = client
        .get_session(wire.b.node_id(), &created.id)
        .await
        .expect("status after reconnect");
    assert_eq!(status["id"], created.id);

    client
        .send_message(wire.b.node_id(), &created.id, "hello remote")
        .await
        .expect("send over the wire");
    let messages = client
        .get_messages(wire.b.node_id(), &created.id, None)
        .await
        .expect("messages over the wire");
    assert_eq!(
        messages["messages"][0]["content"][0]["text"],
        "hello remote"
    );

    let terminated = client
        .terminate_session(wire.b.node_id(), &created.id)
        .await
        .expect("terminate over the wire");
    assert_eq!(terminated["success"], true);
    assert_eq!(*wire.backend_b.spawn_count.lock().unwrap(), 1);
    assert_eq!(
        wire.backend_b.stored_owner(&created.id).await.as_deref(),
        Some(wire.a.node_id())
    );
}

#[tokio::test]
async fn a_deleted_peer_is_refused_over_the_wire() {
    let wire = wire("wire_deleted").await;
    SqliteKnownPeersRepository::new(wire.db_b.clone())
        .delete(wire.a.node_id())
        .await
        .unwrap();

    let client = wire.a.remote_client();
    let error = client
        .create_session(wire.b.node_id(), create_request(None, None))
        .await
        .expect_err("deleted peer must be refused");
    assert!(
        error.is_connection_lost(),
        "expected a connection-level refusal, got {error:?}"
    );
    assert_eq!(*wire.backend_b.spawn_count.lock().unwrap(), 0);
}

/// A transport that drops the first response after the receiver has already
/// processed the request — the exact case the caller's retry must survive.
struct FlakyTransport {
    inner: Arc<crate::p2p::remote_session::client::IrohTransport>,
    drop_next: AtomicBool,
}

#[async_trait]
impl PeerTransport for FlakyTransport {
    async fn call(
        &self,
        peer: &str,
        request: &RemoteRequest,
    ) -> Result<crate::p2p::remote_session::protocol::RemoteResponse, RemoteCallError> {
        let response = self.inner.call(peer, request).await?;
        if self.drop_next.swap(false, Ordering::SeqCst) {
            return Err(RemoteCallError::ConnectionLost(
                "simulated response drop".to_string(),
            ));
        }
        Ok(response)
    }
}

#[tokio::test]
async fn a_dropped_response_is_retried_without_double_spawn() {
    let wire = wire("flaky").await;
    let flaky = Arc::new(FlakyTransport {
        inner: wire.a.iroh_transport(),
        drop_next: AtomicBool::new(true),
    });
    let client = RemoteSessionClient::new(flaky);

    // Attempt 1 reaches the receiver and spawns the session; the response is
    // lost. The retry carries the same request_id and returns the first
    // session without spawning a second one.
    let created = client
        .create_session(wire.b.node_id(), create_request(None, None))
        .await
        .expect("retry succeeded");
    assert_eq!(*wire.backend_b.spawn_count.lock().unwrap(), 1);
    assert_eq!(
        wire.backend_b.stored_owner(&created.id).await.as_deref(),
        Some(wire.a.node_id())
    );
}

#[tokio::test]
async fn a_second_peer_cannot_read_the_first_peers_session_over_the_wire() {
    let dir = temp_dir("two_peers").await;
    let db_b = migrated_db(&dir, "b").await;
    let (ctx_b, backend_b) = test_context(&db_b).await;
    let (b, _) = test_device(&dir, "b", Some(ctx_b)).await;
    let (a, _) = test_device(&dir, "a", None).await;
    let (c, _) = test_device(&dir, "c", None).await;
    a.spawn_background();
    b.spawn_background();
    c.spawn_background();
    pair(&a, &b).await;
    pair(&c, &b).await;
    let peers = SqliteKnownPeersRepository::new(db_b.clone());
    peers
        .update_permissions(a.node_id(), true, "yolo", None)
        .await
        .unwrap();
    peers
        .update_permissions(c.node_id(), true, "yolo", None)
        .await
        .unwrap();

    let created = a
        .remote_client()
        .create_session(b.node_id(), create_request(None, None))
        .await
        .expect("peer a creates");

    let c_client = c.remote_client();
    let error = c_client
        .get_session(b.node_id(), &created.id)
        .await
        .expect_err("peer c must not read peer a's session");
    match error {
        RemoteCallError::Refused { code, .. } => {
            assert_eq!(code, refusal::NOT_SESSION_OWNER)
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    let error = c_client
        .send_message(b.node_id(), &created.id, "intruder")
        .await
        .expect_err("peer c must not message peer a's session");
    assert!(matches!(error, RemoteCallError::Refused { .. }));
    assert_eq!(*backend_b.send_count.lock().unwrap(), 0);
    cleanup(&dir);
}

// ---------------------------------------------------------------------------
// Remote assistant discovery and name resolution (#3887)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_assistants_returns_minimal_metadata_behind_the_delegation_gate() {
    let dir = temp_dir("list_assistants").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, _backend) = test_context(&db).await;
    insert_peer(&db, "peer-on", true, "yolo", None, "linux").await;
    insert_peer(&db, "peer-off", false, "yolo", None, "linux").await;
    SqliteAssistantRepository::new(db.clone())
        .create_assistant(
            "uuid-a".to_string(),
            "Libr Assistant".to_string(),
            json!({
                "description": "Default assistant",
                "systemPrompt": "secret prompt must not leave",
            })
            .to_string(),
        )
        .await
        .expect("assistant insert");

    let ok = ctx
        .handle_request(&RemoteRequest::ListAssistants, "peer-on")
        .await;
    assert_eq!(ok.status, ResponseStatus::Ok, "{}", ok.error_message());
    let assistants = ok.body["assistants"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(assistants.len(), 2);
    let entry = assistants
        .iter()
        .find(|assistant| assistant["id"] == json!("uuid-a"))
        .expect("uuid-a entry");
    assert_eq!(entry["name"], json!("Libr Assistant"));
    assert_eq!(entry["description"], json!("Default assistant"));
    // Minimal metadata only: no system prompt or other config fields.
    assert!(entry.get("systemPrompt").is_none());
    assert!(!ok.body.to_string().contains("secret prompt"));

    let refused = ctx
        .handle_request(&RemoteRequest::ListAssistants, "peer-off")
        .await;
    assert_refused(&refused, refusal::DELEGATION_DISABLED);
    cleanup(&dir);
}

#[tokio::test]
async fn create_session_resolves_a_unique_assistant_name_on_the_receiver() {
    let dir = temp_dir("name_resolves").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;
    SqliteAssistantRepository::new(db.clone())
        .create_assistant(
            "uuid-a".to_string(),
            "Libr Assistant".to_string(),
            "{}".to_string(),
        )
        .await
        .expect("assistant insert");

    let mut session = create_request(None, None);
    session.assistant_id = "Libr Assistant".to_string();
    let response = ctx
        .handle_request(
            &RemoteRequest::CreateSession {
                request_id: "req-name".to_string(),
                session: Box::new(session),
            },
            "peer-b",
        )
        .await;
    assert_eq!(
        response.status,
        ResponseStatus::Ok,
        "{}",
        response.error_message()
    );
    assert_eq!(
        backend.last_assistant_id.lock().unwrap().as_deref(),
        Some("uuid-a")
    );
    cleanup(&dir);
}

#[tokio::test]
async fn create_session_reports_ambiguous_and_missing_assistant_names() {
    let dir = temp_dir("name_ambiguous").await;
    let db = migrated_db(&dir, "recv").await;
    let (ctx, _backend) = test_context(&db).await;
    insert_peer(&db, "peer-b", true, "yolo", None, "linux").await;
    let repo = SqliteAssistantRepository::new(db.clone());
    repo.create_assistant("uuid-a".to_string(), "Dup".to_string(), "{}".to_string())
        .await
        .expect("first assistant");
    repo.create_assistant("uuid-b".to_string(), "Dup".to_string(), "{}".to_string())
        .await
        .expect("second assistant");

    let mut session = create_request(None, None);
    session.assistant_id = "Dup".to_string();
    let ambiguous = ctx
        .handle_request(
            &RemoteRequest::CreateSession {
                request_id: "req-amb".to_string(),
                session: Box::new(session),
            },
            "peer-b",
        )
        .await;
    assert_eq!(ambiguous.status, ResponseStatus::Error);
    assert!(
        ambiguous.error_message().contains("matches 2"),
        "{}",
        ambiguous.error_message()
    );

    let mut session = create_request(None, None);
    session.assistant_id = "Nope".to_string();
    let missing = ctx
        .handle_request(
            &RemoteRequest::CreateSession {
                request_id: "req-miss".to_string(),
                session: Box::new(session),
            },
            "peer-b",
        )
        .await;
    assert_eq!(missing.status, ResponseStatus::Error);
    assert!(missing
        .error_message()
        .contains("Assistant not found: Nope"));
    cleanup(&dir);
}
