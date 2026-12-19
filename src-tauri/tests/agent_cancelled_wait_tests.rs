//! #3086 / #3482: coverage for delegated-wait orchestration and the
//! `wait=true` tool-result conversion used by `agent__checkSession(wait=true)`
//! and `agent__messageToSession(waitForResponse=true)`.
//!
//! Session-level concurrency permits were removed in #3482. These tests cover
//! the remaining wait semantics: terminal/paused child ends, caller cancel,
//! timeout, and the handler result builders — without Active↔Suspended
//! permit handoffs.
//!
//! Root-level test binary so it runs on Windows CI (`integration_tests` is
//! `#![cfg(not(windows))]` because it links WebView).

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::SystemTime;

use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use sea_orm_migration::MigratorTrait;
use serde_json::json;
use tauri_mcp_agent_lib::agent::concurrency::ConcurrencyGate;
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::state::{new_user_prompt_slot, AgentSession};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::builtin::agent::handlers::{
    build_cancelled_wait_check_session_result_from_messages,
    build_paused_child_check_session_result, build_wait_check_session_result,
};
use tauri_mcp_agent_lib::mcp::builtin::agent::utils::{run_delegated_wait, DelegatedWaitDeps};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::migration::Migrator;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode;
use tauri_mcp_agent_lib::repositories::{
    MessageRepository, SessionMetadata, SessionRepository, SessionStatus, SqliteMessageRepository,
    SqliteSessionRepository,
};
use tauri_mcp_agent_lib::{
    get_active_sessions, get_message_repository, get_session_bus, init_active_sessions,
    init_session_bus, set_database_connection, set_message_repository, set_session_repository,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

// ─── Shared runtime / globals ────────────────────────────────────────────────
//
// SeaORM's SQLite pool is runtime-affine, and the bus/active-map globals are
// OnceLock singletons, so the whole binary shares exactly one tokio runtime
// and one set of global primitives. The concurrency gate is deliberately NOT
// global here: each test owns its gate, so gate pressure in one test can
// never starve another. Tests still serialize on TEST_GUARD because they
// share the global active-session map and session bus.

static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
static TEST_GUARD: StdMutex<()> = StdMutex::new(());
static GLOBALS_ONCE: OnceLock<()> = OnceLock::new();
static DB: tokio::sync::OnceCell<DatabaseConnection> = tokio::sync::OnceCell::const_new();
static SESSION_REPO: tokio::sync::OnceCell<Arc<SqliteSessionRepository>> =
    tokio::sync::OnceCell::const_new();

fn rt() -> &'static tokio::runtime::Runtime {
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("shared test runtime")
    })
}

/// Serialize on TEST_GUARD and run `f` on the shared runtime.
fn run_test<F>(f: F)
where
    F: std::future::Future<Output = ()>,
{
    let guard = TEST_GUARD
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    rt().block_on(async move {
        init_globals().await;
        f.await;
        drop(guard);
    });
}

async fn setup_isolated_db() -> DatabaseConnection {
    tauri_mcp_agent_lib::lifecycle::database::register_sqlite_vec();
    let db = Database::connect("sqlite::memory:")
        .await
        .expect("in-memory sqlite should connect");
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        "PRAGMA foreign_keys = ON".to_string(),
    ))
    .await
    .expect("foreign_keys pragma should apply");
    Migrator::up(&db, None)
        .await
        .expect("migrations should run");
    db
}

/// One-time global init: DB + session repository + bus + active-session map.
/// Repeated calls are no-ops (OnceLock semantics of the underlying state).
async fn init_globals() {
    if GLOBALS_ONCE.get().is_some() {
        return;
    }
    let db = DB.get_or_init(setup_isolated_db).await.clone();
    SESSION_REPO
        .get_or_init(|| async { Arc::new(SqliteSessionRepository::new(db.clone())) })
        .await;

    set_session_repository(SqliteSessionRepository::new(db.clone()));
    set_message_repository(SqliteMessageRepository::new(db.clone()));
    set_database_connection(db);

    init_session_bus(SessionBus::new());
    init_active_sessions(Arc::new(RwLock::new(HashMap::new())));
}

fn session_repo() -> Arc<SqliteSessionRepository> {
    SESSION_REPO.get().expect("globals initialized").clone()
}

type ActiveMap = Arc<RwLock<HashMap<String, AgentSession>>>;

fn active_map() -> ActiveMap {
    get_active_sessions().clone()
}

// ─── Fixtures ────────────────────────────────────────────────────────────────

fn session_meta(id: &str, status: SessionStatus, parent: Option<&str>) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: id.to_string(),
        name: Some(format!("session-{id}")),
        status,
        model: "gpt-test".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: parent.map(str::to_string),
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: now,
        updated_at: now,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation: WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    }
}

/// Minimal runtime session for the global active map (same map the
/// production manager runs on). Integration tests are an external crate, so
/// the crate-internal `build_test_session` helper is not reachable here.
fn runtime_agent_session(metadata: SessionMetadata) -> AgentSession {
    AgentSession {
        metadata,
        is_running: true,
        waiting_for_slot: false,
        provider_llm_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(Vec::new())),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(Some(SystemTime::now()))),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0)),
        pending_events: Arc::new(RwLock::new(
            tauri_mcp_agent_lib::agent::state::PendingEventManager::new(),
        )),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: new_user_prompt_slot(),
        context_registry: Arc::new(
            tauri_mcp_agent_lib::agent::context::registry::ContextRegistry::new(),
        ),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: tauri_mcp_agent_lib::agent::state::CompactionRuntimeState::with_test_state(
            tauri_mcp_agent_lib::agent::state::CompactionPhase::Idle,
            None,
        ),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        session_context_epoch: Arc::new(RwLock::new(None)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

/// Persist caller + child rows and register both in the active map.
async fn seed_sessions(caller_id: &str, child_id: &str, child_status: SessionStatus) {
    let repo = session_repo();
    repo.upsert_session(&session_meta(caller_id, SessionStatus::Busy, None))
        .await
        .expect("caller session upsert");
    seed_child(child_id, child_status.clone(), Some(caller_id)).await;

    let active = active_map();
    active.write().await.insert(
        caller_id.to_string(),
        runtime_agent_session(session_meta(caller_id, SessionStatus::Busy, None)),
    );
    active.write().await.insert(
        child_id.to_string(),
        runtime_agent_session(session_meta(child_id, child_status, Some(caller_id))),
    );
}

/// Persist a child session row with one assistant message (no active-map
/// entry) — enough for the result-conversion functions, which read the DB
/// and the global repositories only.
async fn seed_child(child_id: &str, child_status: SessionStatus, parent: Option<&str>) {
    session_repo()
        .upsert_session(&session_meta(child_id, child_status, parent))
        .await
        .expect("child session upsert");
    get_message_repository()
        .insert(&assistant_message(
            child_id,
            &format!("{child_id}-a1"),
            "child output",
        ))
        .await
        .expect("child message insert");
}

fn assistant_message(session_id: &str, id: &str, text: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: "assistant".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 1,
        updated_at: 1,
        source: None,
        error: None,
        metadata: None,
    }
}

async fn cleanup_active_sessions(ids: &[&str]) {
    let active = active_map();
    let mut active = active.write().await;
    for id in ids {
        active.remove(*id);
    }
}

fn extract_status(session: &serde_json::Value) -> String {
    session
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn extract_text(result: &tauri_mcp_agent_lib::mcp::types::MCPResult) -> String {
    result
        .content
        .as_ref()
        .expect("text content expected")
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn wait_deps<'a>(
    active: &'a ActiveMap,
    repo: &'a Arc<dyn SessionRepository>,
) -> DelegatedWaitDeps<'a> {
    DelegatedWaitDeps {
        active_sessions: active,
        session_repo: repo,
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────────

/// A child that settles to Paused ends the wait with a paused snapshot.
#[test]
fn paused_child_ends_wait_with_paused_snapshot() {
    run_test(async {
        let caller = "caller-paused";
        let child = "child-paused";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            session_repo()
                .update_status(child, SessionStatus::Paused, None)
                .await
                .expect("pause child");
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);
        let (session, _) = wait_res.expect("paused child ends the wait");
        assert_eq!(extract_status(&session), "paused");
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// A child that settles to Idle ends the wait with an idle snapshot.
#[test]
fn idle_child_ends_wait_with_idle_snapshot() {
    run_test(async {
        let caller = "caller-idle";
        let child = "child-idle";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            session_repo()
                .update_status(child, SessionStatus::Idle, None)
                .await
                .expect("complete child");
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);
        let (session, _) = wait_res.expect("idle child ends the wait");
        assert_eq!(extract_status(&session), "idle");
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// Caller-side cancel while waiting reports "interrupted".
#[test]
fn caller_cancelled_wait_returns_interrupted() {
    run_test(async {
        let caller = "caller-cancel";
        let child = "child-cancel";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            // Let the wait enter its poll loop first.
            tokio::task::yield_now().await;
            let flag = {
                let active = active_map();
                let active = active.read().await;
                active
                    .get(caller)
                    .expect("caller in active map")
                    .cancel_pending
                    .clone()
            };
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            get_session_bus().notify_status_change(caller);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);
        let err = wait_res.expect_err("cancelled caller must error");
        assert!(err.contains("interrupted"), "got: {err}");
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// Real timeout at the 5s wait floor when the child never settles.
#[test]
fn timeout_returns_timeout_error() {
    run_test(async {
        let caller = "caller-timeout";
        let child = "child-timeout";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let err = run_delegated_wait(&deps, caller, child, 5)
            .await
            .expect_err("non-settling child must time out");
        assert!(err.contains("timed out"), "got: {err}");
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// #3538 G1.3: a delegated wait on a non-finished child releases the caller's
/// provider slot before blocking, so another session on the same provider can
/// run LLM work while the child works.
#[test]
fn delegated_wait_releases_caller_slot_while_child_runs() {
    run_test(async {
        let caller = "caller-slot-block";
        let child = "child-slot-block";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        // The caller holds a provider slot on a test-local gate.
        let gate = ConcurrencyGate::new(2, 4);
        let permit = gate.acquire_llm_request("p1").await.expect("provider slot");
        active_map()
            .write()
            .await
            .get_mut(caller)
            .expect("caller in active map")
            .provider_llm_permit = Some(permit);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        // The child never settles: the wait blocks and then times out, and the
        // release must have happened before the blocking wait.
        let err = run_delegated_wait(&deps, caller, child, 5)
            .await
            .expect_err("non-settling child must time out");
        assert!(err.contains("timed out"), "got: {err}");

        let holder = active.read().await;
        assert!(
            holder
                .get(caller)
                .expect("caller in active map")
                .provider_llm_permit
                .is_none(),
            "a blocking delegated wait must release the caller's provider slot (#3538)"
        );
        drop(holder);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// #3538 G1.3: a delegated wait whose child already finished is the fast
/// path — the caller keeps its provider slot.
#[test]
fn delegated_wait_keeps_caller_slot_when_child_finished() {
    run_test(async {
        let caller = "caller-slot-keep";
        let child = "child-slot-keep";
        seed_sessions(caller, child, SessionStatus::Idle).await;

        let gate = ConcurrencyGate::new(2, 4);
        let permit = gate.acquire_llm_request("p1").await.expect("provider slot");
        active_map()
            .write()
            .await
            .get_mut(caller)
            .expect("caller in active map")
            .provider_llm_permit = Some(permit);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let _ = run_delegated_wait(&deps, caller, child, 30).await;

        let holder = active.read().await;
        assert!(
            holder
                .get(caller)
                .expect("caller in active map")
                .provider_llm_permit
                .is_some(),
            "the finished-child fast path must keep the caller's provider slot (#3538)"
        );
        drop(holder);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// A vanished caller fails fast instead of waiting on a dead token.
#[test]
fn vanished_caller_fails_fast() {
    run_test(async {
        let child = "child-vanished";
        seed_child(child, SessionStatus::Busy, None).await;

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let err = run_delegated_wait(&deps, "missing-caller", child, 5)
            .await
            .expect_err("missing caller must fail");
        assert!(
            err.contains("not active") || err.contains("missing"),
            "got: {err}"
        );
        cleanup_active_sessions(&[child]).await;
    });
}

/// Queued child cancelled to Paused while the parent waits ends as paused.
#[test]
fn queued_child_cancelled_while_parent_waits_reports_paused() {
    run_test(async {
        let caller = "caller-queued";
        let child = "child-queued";
        seed_sessions(caller, child, SessionStatus::Queued).await;

        let child_token = {
            let active = active_map();
            let active = active.read().await;
            active
                .get(child)
                .expect("child in active map")
                .cancellation_token
                .clone()
        };

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = wait_deps(&active, &repo);

        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async move {
            tokio::task::yield_now().await;
            child_token.cancel();
            session_repo()
                .update_status(child, SessionStatus::Paused, None)
                .await
                .expect("cancel path persists Paused");
            if let Some(session) = active_map().write().await.get_mut(child) {
                session.metadata.status = SessionStatus::Paused;
            }
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);
        let (session, _) = wait_res.expect("cancelled queued child ends wait");
        assert_eq!(extract_status(&session), "paused");

        let result = build_wait_check_session_result(Ok((session, 0)), &repo, child, 30, None)
            .await
            .expect("conversion");
        assert_eq!(result.is_error, Some(true));
        let structured = result.structured_content.as_ref().expect("structured");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// G3.2 (post-wait): paused → cancelled failure; idle → success.
#[test]
fn wait_result_conversion_maps_paused_to_cancelled_and_idle_to_success() {
    run_test(async {
        let child = "child-g32-post";
        seed_child(child, SessionStatus::Paused, None).await;
        let repo: Arc<dyn SessionRepository> = session_repo();

        let paused_result = build_wait_check_session_result(
            Ok((json!({ "id": child, "status": "paused" }), 0u64)),
            &repo,
            child,
            30,
            None,
        )
        .await
        .expect("post-wait conversion must succeed");
        assert_eq!(paused_result.is_error, Some(true));
        let structured = paused_result
            .structured_content
            .as_ref()
            .expect("structured");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );
        let text = extract_text(&paused_result);
        assert!(text.contains("cancelled before finishing"), "got: {text}");

        let idle_result = build_wait_check_session_result(
            Ok((json!({ "id": child, "status": "idle" }), 0u64)),
            &repo,
            child,
            30,
            None,
        )
        .await
        .expect("post-wait conversion must succeed");
        assert_ne!(idle_result.is_error, Some(true));
        let text = extract_text(&idle_result);
        assert!(text.contains("is terminal (idle)"), "got: {text}");
    });
}

/// G3.2 (pre-wait): already-paused child splits on wait flag.
#[test]
fn paused_child_before_check_splits_on_wait_flag() {
    run_test(async {
        let child = "child-g32-pre";
        seed_child(child, SessionStatus::Paused, None).await;

        let wait_true = build_paused_child_check_session_result(true, child, 1, None)
            .await
            .expect("pre-wait conversion must succeed");
        assert_eq!(wait_true.is_error, Some(true));
        let structured = wait_true.structured_content.as_ref().expect("structured");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );

        let wait_false = build_paused_child_check_session_result(false, child, 1, None)
            .await
            .expect("pre-wait conversion must succeed");
        assert_ne!(wait_false.is_error, Some(true));
        let text = extract_text(&wait_false);
        assert!(
            text.contains("is paused and will not make progress"),
            "got: {text}"
        );
    });
}

/// S1.1: cancelled-wait builder contract.
#[test]
fn cancelled_builder_uses_own_copy_and_error_fields() {
    let messages = vec![serde_json::json!({ "id": "a1", "role": "assistant", "content": [] })];
    let result = build_cancelled_wait_check_session_result_from_messages(
        "child-builder",
        2,
        &messages,
        None,
    );

    assert_eq!(result.is_error, Some(true));
    let structured = result.structured_content.as_ref().expect("structured");
    assert_eq!(
        structured.get("status").and_then(|v| v.as_str()),
        Some("cancelled")
    );
    assert_eq!(
        structured.get("responseStatus").and_then(|v| v.as_str()),
        Some("error")
    );
    assert_eq!(
        structured
            .get("abnormalTermination")
            .and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        structured.get("recoverable").and_then(|v| v.as_bool()),
        Some(true)
    );
    assert_eq!(
        structured.get("recoveryStrategy").and_then(|v| v.as_str()),
        Some("agent__messageToSession")
    );

    let text = extract_text(&result);
    assert!(
        text.contains("was cancelled before finishing the delegated task"),
        "got: {text}"
    );
    assert!(!text.contains("is paused"), "got: {text}");
}
