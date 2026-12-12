//! #3086 G1.1/G1.3/G2.1/G3.1/G3.2: coverage for the delegated-wait
//! orchestration and the `wait=true` tool-result conversion used by
//! `agent__checkSession(wait=true)` and
//! `agent__messageToSession(waitForResponse=true)`.
//!
//! Root-level test binary so it runs on Windows CI (`integration_tests` is
//! `#![cfg(not(windows))]` because it links WebView).
//!
//! #3086 G2.2: these tests run against `run_delegated_wait` (permit
//! secure/suspend/wait/restore) and `build_wait_check_session_result` /
//! `build_paused_child_check_session_result` (the handler's result
//! conversion) — all production functions that take plain runtime
//! primitives (`DelegatedWaitDeps`: gate + active-session map + session
//! repository; message fetch goes through the global repositories). A `Wry`
//! `AppHandle` cannot be fabricated in a test process — the round-1
//! zero-filled mock was an invalid value (UB) — so the handler's wait path
//! is exercised through these same functions it calls itself (#3086 G3.2).
//!
//! #3086 G2.3: no fixed sleeps for synchronization. Filler tasks signal via
//! oneshot acks when they have taken the slot the caller freed on suspend,
//! and status flips run as drivers `tokio::join!`ed with the wait and act
//! only after the ack is observed. The only real delay is the 5s
//! wait-timeout floor in the timeout test, which is the system under test.
//!
//! Covered invariants:
//! - G1.1: when the wait ends abnormally and the gate is full, the wait
//!   still returns (never blocks on the gate) and the caller's active
//!   permit is left missing (the LLM loop re-acquires it via
//!   `ensure_active_permit_for_llm` before its next request).
//! - G1.3/G3.2 (pre-wait): a child already paused when the check starts is
//!   a cancelled failure for wait=true and keeps the paused-success copy
//!   for wait=false (`build_paused_child_check_session_result`).
//! - G3.2 (post-wait): the wait→result conversion maps a `paused` child
//!   end to the cancelled failure and an `idle` end to a success terminal
//!   result (`build_wait_check_session_result`).
//! - G2.1/S3.2: a second wait in the same tool batch (previous wait ended
//!   with the gate full, leaving no permit) queues through the
//!   concurrency queue while the gate is still full and succeeds — it
//!   never fails with "not holding an active concurrency permit".
//! - G3.1: the parent waits while the child is `Queued` and both slots are
//!   held; the production cancel path's writes (token cancelled, `Paused`
//!   — not `Idle`, cancel.rs — bus wake) end the parent's wait as a
//!   failure result, without freeing a slot.
//! - Caller-side cancel: the wait reports "interrupted" and the permit is
//!   restored when a slot is free.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};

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
use tokio::sync::{oneshot, RwLock};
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

/// Gate geometry used by most tests: two active slots (caller + third
/// party) and four suspended slots, so a filler task can deterministically
/// take the slot the caller frees on suspend.
fn two_slot_gate() -> ConcurrencyGate {
    ConcurrencyGate::new(2, 4, 10, 20)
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
    }
}

/// Minimal runtime session for the global active map (same map the
/// production manager runs on). Integration tests are an external crate, so
/// the crate-internal `build_test_session` helper is not reachable here.
fn runtime_agent_session(metadata: SessionMetadata) -> AgentSession {
    AgentSession {
        metadata,
        is_running: true,
        active_permit: None,
        waiting_for_slot: false,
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

async fn caller_permit(gate: &ConcurrencyGate, caller_id: &str) {
    let permit = gate
        .acquire_active_agent()
        .await
        .expect("caller active permit");
    get_active_sessions()
        .write()
        .await
        .get_mut(caller_id)
        .expect("caller in active map")
        .active_permit = Some(permit);
}

async fn caller_permit_held(caller_id: &str) -> bool {
    get_active_sessions()
        .read()
        .await
        .get(caller_id)
        .and_then(|session| session.active_permit.as_ref())
        .is_some()
}

/// Spawn a filler task that takes the active slot the caller frees on
/// suspend, signals via `ack_tx` **after** it holds the slot, and releases
/// the slot only when `release_rx` resolves. This is the event-based
/// replacement for the fixed pre-suspend sleeps (G2.3).
///
/// The test must run the filler's consumer side (the driver that waits for
/// `ack_rx` and flips the child status) **concurrently** with
/// `run_delegated_wait` — the filler can only take a slot once the caller
/// has suspended inside the wait.
fn spawn_slot_filler(
    gate: &Arc<ConcurrencyGate>,
    ack_tx: oneshot::Sender<()>,
    release_rx: oneshot::Receiver<()>,
) -> tokio::task::JoinHandle<Arc<ConcurrencyGate>> {
    let gate = Arc::clone(gate);
    rt().spawn(async move {
        let permit = gate.acquire_active_agent().await.expect("filler permit");
        let _ = ack_tx.send(());
        let _ = release_rx.await;
        drop(permit);
        gate
    })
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

// ─── Tests ───────────────────────────────────────────────────────────────────

/// G1.1 + G1.3: the child goes Paused while the caller waits and a filler
/// took the slot the caller freed on suspend (gate full). The wait must
/// still return the child snapshot (never block on the gate), and the
/// caller's active permit must be left missing — the LLM loop re-acquires
/// it via `ensure_active_permit_for_llm` before the next request.
#[test]
fn paused_child_with_full_gate_returns_without_restoring_permit() {
    run_test(async {
        let caller = "caller-g11";
        let child = "child-g11";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;

        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // The driver runs concurrently with the wait: the filler takes the
        // slot only after the caller suspends inside the wait, and the child
        // is paused only after the filler's ack — event sync, no sleeps
        // (G2.3). The 20s bound only turns a broken wake into a test panic
        // instead of a CI hang; it is never the sync itself.
        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
            session_repo()
                .update_status(child, SessionStatus::Paused, None)
                .await
                .expect("pause child");
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);

        let (session, _wake_count) =
            wait_res.expect("a full gate must never block the wait result");

        assert_eq!(
            extract_status(&session),
            "paused",
            "G1.3: a paused child ends the wait and is reported as paused to the handler"
        );
        assert!(
            !caller_permit_held(caller).await,
            "G1.1: permit must be absent (not silently restored) when the gate is full"
        );

        drop(release_tx);
        let gate = filler.await.expect("filler join");
        drop(third);
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// #3435: the gate is full — the caller and a third party hold both active
/// slots and a filler takes the slot the caller frees on suspend. A child
/// that settles normally (Idle) must end the wait with its terminal result:
/// the unified non-blocking wait end (`try_resume`) must never block on the
/// gate, normal end included.
#[test]
fn terminal_child_with_full_gate_returns_result_without_waiting_for_slot() {
    run_test(async {
        let caller = "caller-3435";
        let child = "child-3435";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;

        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // Same event-driven driver as the paused-gate test, but the child
        // settles normally (Idle). The wait itself is bounded so a regression
        // back to a blocking wait-end fails fast instead of hanging CI.
        let wait = tokio::time::timeout(
            Duration::from_secs(20),
            run_delegated_wait(&deps, caller, child, 30),
        );
        let driver = async {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
            session_repo()
                .update_status(child, SessionStatus::Idle, None)
                .await
                .expect("complete child");
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);

        let (session, _wake_count) = wait_res
            .expect("the wait must not block on a full gate")
            .expect("a terminal child must end the wait");

        assert_eq!(
            extract_status(&session),
            "idle",
            "#3435: a settled child's terminal result must be returned at once"
        );
        assert!(
            !caller_permit_held(caller).await,
            "#3435: a full gate must leave the caller permitless instead of blocking"
        );

        drop(release_tx);
        let gate = filler.await.expect("filler join");
        drop(third);
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// Caller-side cancel while waiting: the wait reports "interrupted" and the
/// caller's permit is restored because a slot was free (`try_resume`).
#[test]
fn caller_cancelled_wait_returns_interrupted_and_restores_permit() {
    run_test(async {
        let caller = "caller-g11b";
        let child = "child-g11b";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let gate = Arc::new(two_slot_gate());
        caller_permit(&gate, caller).await;

        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // Driver runs concurrently with the wait (see the paused-child
        // test): the caller is cancelled only after the filler's ack proves
        // the caller suspended and the filler took the freed slot (G2.3).
        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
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

        let err =
            wait_res.expect_err("a cancelled caller must surface an error, not a success snapshot");
        assert!(
            err.contains("interrupted"),
            "expected interrupted error, got: {err}"
        );

        // A slot was free (only the filler holds one) → the abnormal-end
        // path restored the permit via try_resume.
        assert!(
            caller_permit_held(caller).await,
            "permit must be restored when a slot is free on abnormal wait end"
        );

        drop(release_tx);
        let gate = filler.await.expect("filler join");
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// Real timeout at the 5s wait floor with the gate full: the wait terminates
/// with the timeout error (the handler turns it into the non-error timeout
/// result) and the caller's permit is left missing. The 5s here is the
/// system under test, not a synchronization sleep.
#[test]
fn timeout_with_full_gate_returns_without_restoring_permit() {
    run_test(async {
        let caller = "caller-g11c";
        let child = "child-g11c";
        // Running child never settles → wait times out.
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;

        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // Driver runs concurrently (see the paused-child test): the filler
        // occupies the second slot across the whole timeout window.
        let wait = run_delegated_wait(&deps, caller, child, 5);
        let driver = async {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
        };
        let (wait_res, ()) = tokio::join!(wait, driver);

        let err = wait_res.expect_err("a non-settling child must time out");
        assert!(
            err.contains("timed out"),
            "expected timeout error, got: {err}"
        );
        assert!(
            !caller_permit_held(caller).await,
            "G1.1: permit must be absent after a timeout wait with a full gate"
        );

        drop(release_tx);
        let gate = filler.await.expect("filler join");
        drop(third);
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// G2.1 (blocker) + S3.2: two waits in one tool batch. Tool calls run
/// sequentially, so the second `checkSession(wait=true)` /
/// `messageToSession(waitForResponse=true)` starts after the first ended
/// abnormally with the gate full and left the caller without a permit.
/// Before the fix the second wait failed with "not holding an active
/// concurrency permit"; now the caller re-acquires its slot through the
/// concurrency queue instead. S3.2: the second wait starts while the gate
/// is **still full** — exactly the state the first wait left behind — and
/// only succeeds when a slot frees while it is queued.
#[test]
fn second_wait_in_same_batch_reacquires_permit_instead_of_failing() {
    run_test(async {
        let caller = "caller-g21";
        let child = "child-g21";
        seed_sessions(caller, child, SessionStatus::Busy).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;

        // Wait #1: ends Paused+gate-full, which leaves the caller permitless.
        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // Driver runs concurrently (see the paused-child test).
        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
            session_repo()
                .update_status(child, SessionStatus::Paused, None)
                .await
                .expect("pause child");
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);
        let _ = wait_res.expect("first wait must deliver its result");
        assert!(
            !caller_permit_held(caller).await,
            "precondition: the first wait must leave the caller without a permit"
        );

        // S3.2: wait #2 starts while the gate is STILL full (filler holds
        // the caller-freed slot, third party holds its own). The caller has
        // no permit, so the wait must enter the concurrency queue and only
        // succeed once the filler releases its slot while wait #2 waits.
        assert!(
            gate.try_acquire_active_agent().is_none(),
            "S3.2 precondition: the gate must still be full when the second wait starts"
        );

        let wait2 = run_delegated_wait(&deps, caller, child, 30);
        let releaser = async {
            drop(release_tx);
            let _filler_gate = filler.await.expect("filler join");
        };
        let (wait_res, ()) = tokio::join!(wait2, releaser);
        let (session, _) = wait_res.expect("G2.1/S3.2: the second wait must queue while the gate is full and succeed when a slot frees, not fail with 'not holding an active concurrency permit'");
        assert_eq!(extract_status(&session), "paused");
        assert!(
            caller_permit_held(caller).await,
            "the re-acquired wait must end with the permit restored (a slot was free)"
        );

        drop(third);
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// G3.2 (post-wait): the wait→result conversion itself. A `paused` child
/// end (cancelled while the parent waited) must become the cancelled
/// failure, and an `idle` end the success terminal result — both through
/// the production `build_wait_check_session_result` the handler calls.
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
        assert_eq!(
            paused_result.is_error,
            Some(true),
            "G3.2: a paused wait end must be a failure, not the paused-success copy"
        );
        let structured = paused_result
            .structured_content
            .as_ref()
            .expect("structured content");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );
        let text = extract_text(&paused_result);
        assert!(text.contains("cancelled before finishing"), "got: {text}");
        assert!(!text.contains("is paused"), "got: {text}");

        let idle_result = build_wait_check_session_result(
            Ok((json!({ "id": child, "status": "idle" }), 0u64)),
            &repo,
            child,
            30,
            None,
        )
        .await
        .expect("post-wait conversion must succeed");
        assert_ne!(
            idle_result.is_error,
            Some(true),
            "an idle terminal end must stay a success"
        );
        let text = extract_text(&idle_result);
        assert!(text.contains("is terminal (idle)"), "got: {text}");
    });
}

/// G3.2 (pre-wait): a child already `paused` when the check starts.
/// `wait=true` must report the same cancelled failure as the post-wait
/// path (a child cancelled between a `messageToSession` send and the check
/// must not look like success); `wait=false` keeps the paused-success
/// copy — both through the production `build_paused_child_check_session_result`.
#[test]
fn paused_child_before_check_splits_on_wait_flag() {
    run_test(async {
        let child = "child-g32-pre";
        seed_child(child, SessionStatus::Paused, None).await;

        let wait_true = build_paused_child_check_session_result(true, child, 1, None)
            .await
            .expect("pre-wait conversion must succeed");
        assert_eq!(
            wait_true.is_error,
            Some(true),
            "G3.2: a child cancelled before the wait must not look like success"
        );
        let structured = wait_true
            .structured_content
            .as_ref()
            .expect("structured content");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );
        let text = extract_text(&wait_true);
        assert!(text.contains("cancelled before finishing"), "got: {text}");

        let wait_false = build_paused_child_check_session_result(false, child, 1, None)
            .await
            .expect("pre-wait conversion must succeed");
        assert_ne!(
            wait_false.is_error,
            Some(true),
            "wait=false keeps the paused-success copy"
        );
        let text = extract_text(&wait_false);
        assert!(
            text.contains("is paused and will not make progress"),
            "got: {text}"
        );
    });
}

/// G3.1 (blocker): the parent waits while the child is `Queued`, and the
/// production cancel path ends the wait. Cancelling a queued /
/// no-in-flight child does NOT free an active slot and does NOT write
/// `Idle` — `cancel.rs` persists `Paused` (the token is cancelled so the
/// queued start can never begin). The parent's wait must end with the
/// `paused` snapshot, and the handler-side conversion
/// (`build_wait_check_session_result`) must turn it into the cancelled
/// failure result while both slots stay held by third parties.
#[test]
fn queued_child_cancelled_while_parent_waits_reports_failure() {
    run_test(async {
        let caller = "caller-g31";
        let child = "child-g31";
        // The child sits in the queue: Queued in DB + active map, no slot.
        seed_sessions(caller, child, SessionStatus::Queued).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;
        assert!(
            gate.try_acquire_active_agent().is_none(),
            "precondition: both slots (caller + third party) are held, so the child stays queued"
        );

        let child_token = {
            let active = active_map();
            let active = active.read().await;
            active
                .get(child)
                .expect("child in active map")
                .cancellation_token
                .clone()
        };

        let (ack_tx, ack_rx) = oneshot::channel::<()>();
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let filler = spawn_slot_filler(&gate, ack_tx, release_rx);

        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };

        // The parent starts waiting on the Queued child (`queued` is not a
        // terminal status, so the wait loops). The driver runs concurrently
        // (G2.3): only after the filler's ack proves the caller suspended
        // and the filler took the freed slot (filler + third now hold both
        // slots) does it apply the production cancel path's writes for a
        // queued child — token cancelled, `Paused` in DB (cancel.rs), map
        // updated, bus wake.
        let wait = run_delegated_wait(&deps, caller, child, 30);
        let driver = async move {
            tokio::time::timeout(Duration::from_secs(20), ack_rx)
                .await
                .expect("filler took the caller-freed slot within 20s")
                .expect("filler ack channel open");
            child_token.cancel();
            session_repo()
                .update_status(child, SessionStatus::Paused, None)
                .await
                .expect("cancel path persists Paused for a queued child");
            if let Some(session) = active_map().write().await.get_mut(child) {
                session.metadata.status = SessionStatus::Paused;
            }
            get_session_bus().notify_status_change(child);
        };
        let (wait_res, ()) = tokio::join!(wait, driver);

        let snapshot_status = wait_res
            .as_ref()
            .map(|(session, _)| extract_status(session))
            .unwrap_or_else(|err| {
                panic!("the parent's wait must return after the queued child was cancelled: {err}")
            });
        assert_eq!(
            snapshot_status, "paused",
            "G3.1: cancelling a queued child writes Paused (cancel.rs), never Idle"
        );

        // The handler's whole wait=true conversion is the production
        // function — a paused end must become the cancelled failure.
        let result = build_wait_check_session_result(wait_res, &repo, child, 30, None)
            .await
            .expect("wait-result conversion must succeed");
        assert_eq!(
            result.is_error,
            Some(true),
            "G3.1/G3.2: a child cancelled while the parent waited must not be reported as success"
        );
        let structured = result
            .structured_content
            .as_ref()
            .expect("structured content");
        assert_eq!(
            structured.get("status").and_then(|v| v.as_str()),
            Some("cancelled")
        );
        let text = extract_text(&result);
        assert!(text.contains("cancelled before finishing"), "got: {text}");

        // Both slots were held across the whole wait (filler + third): the
        // abnormal-end restore could not resume the permit, and the cancel
        // itself never freed a slot.
        assert!(
            !caller_permit_held(caller).await,
            "G1.1: permit stays absent when both slots are still held"
        );
        assert!(
            gate.try_acquire_active_agent().is_none(),
            "G3.1: cancelling a queued child must not free an active slot"
        );

        drop(release_tx);
        let gate = filler.await.expect("filler join");
        drop(third);
        drop(gate);
        cleanup_active_sessions(&[caller, child]).await;
    });
}

/// S1.1: builder-level contract for the cancelled-wait tool result the
/// handler produces for a paused/cancelled child after `run_delegated_wait`
/// returns. Asserted here (no manager needed) so the abnormal-end copy and
/// error fields keep contract coverage without an `AppHandle`.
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
    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content");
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
