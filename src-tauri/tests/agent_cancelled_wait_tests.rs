//! #3086 G1.1/G1.3/G2.1/G2.4: coverage for the delegated-wait orchestration
//! used by `agent__checkSession(wait=true)` and
//! `agent__messageToSession(waitForResponse=true)`.
//!
//! Root-level test binary so it runs on Windows CI (`integration_tests` is
//! `#![cfg(not(windows))]` because it links WebView).
//!
//! #3086 G2.2: these tests run against `run_delegated_wait` and the plain
//! runtime primitives it takes (`DelegatedWaitDeps`: gate + active-session
//! map + session repository). A `Wry` `AppHandle` cannot be fabricated in a
//! test process — the round-1 zero-filled mock was an invalid value (UB) —
//! so the round-1 tests that constructed a full `AgentSessionManager` /
//! `AgentServer` are replaced by orchestration-level tests. The handler
//! itself is unchanged except that its wait block is now a single call into
//! this tested orchestration; the copy/shape of the abnormal-end tool result
//! stays covered by the builder unit test at the bottom of this file.
//!
//! #3086 G2.3: no fixed sleeps for synchronization. Filler tasks signal via
//! oneshot acks when they have taken the slot the caller freed on suspend,
//! and status flips happen only after the ack is observed. The only real
//! delay is the 5s wait-timeout floor in the timeout test, which is the
//! system under test.
//!
//! Covered invariants:
//! - G1.1: when the wait ends abnormally and the gate is full, the wait
//!   still returns (never blocks on the gate) and the caller's active
//!   permit is left missing (the LLM loop re-acquires it via
//!   `ensure_active_permit_for_llm` before its next request).
//! - G1.3: a paused child ends the wait and is reported as `paused` to the
//!   handler, which converts it to the cancelled failure copy (builder
//!   contract asserted below).
//! - G2.1: a second wait in the same tool batch (previous wait ended with
//!   the gate full, leaving no permit) re-acquires its slot through the
//!   concurrency queue instead of failing with "not holding an active
//!   concurrency permit".
//! - G2.4: a child cancelled while queued leaves the queue
//!   (`acquire_queued_permit` → `Cancelled`), the parent's wait completes
//!   with the child's cancelled-end status, and third-party slots stay
//!   held.
//! - Caller-side cancel: the wait reports "interrupted" and the permit is
//!   restored when a slot is free.

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::{Duration, SystemTime};

use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use sea_orm_migration::MigratorTrait;
use tauri_mcp_agent_lib::agent::concurrency::{
    acquire_queued_permit, ConcurrencyGate, QueuedPermitError,
};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::state::{new_user_prompt_slot, AgentSession};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::builtin::agent::handlers::build_cancelled_wait_check_session_result_from_messages;
use tauri_mcp_agent_lib::mcp::builtin::agent::utils::{run_delegated_wait, DelegatedWaitDeps};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::migration::Migrator;
use tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteSessionRepository,
};
use tauri_mcp_agent_lib::{
    get_active_sessions, get_session_bus, init_active_sessions, init_session_bus,
    set_database_connection, set_session_repository,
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
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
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
        last_session_context_snapshot: Arc::new(RwLock::new(None)),
        session_context_turns_since_force_fresh: Arc::new(RwLock::new(0)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
    }
}

/// Persist caller + child rows and register both in the active map.
async fn seed_sessions(caller_id: &str, child_id: &str, child_status: SessionStatus) {
    let repo = session_repo();
    repo.upsert_session(&session_meta(caller_id, SessionStatus::Busy, None))
        .await
        .expect("caller session upsert");
    repo.upsert_session(&session_meta(
        child_id,
        child_status.clone(),
        Some(caller_id),
    ))
    .await
    .expect("child session upsert");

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

/// G2.1 (blocker): two waits in one tool batch. Tool calls run sequentially,
/// so the second `checkSession(wait=true)` / `messageToSession(waitForResponse=true)`
/// starts after the first ended abnormally with the gate full and left the
/// caller without a permit. Before the fix the second wait failed with
/// "not holding an active concurrency permit"; now the caller re-acquires
/// its slot through the concurrency queue instead.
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

        // Wait #2 in the same batch: a slot frees (filler released), and the
        // caller must queue back in instead of failing.
        drop(release_tx);
        let _filler_gate = filler.await.expect("filler join");

        let (session, _) = run_delegated_wait(&deps, caller, child, 30)
            .await
            .expect("G2.1: second wait must re-acquire its slot, not fail with 'not holding an active concurrency permit'");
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

/// G2.4: a Queued child cancelled while waiting for its active slot. The
/// production queue path (`acquire_queued_permit`, the exact call
/// `workflow/start.rs` runs for Queued children) must report `Cancelled` —
/// the child leaves the queue — and the parent's wait must complete with
/// the child's cancelled-end status while third-party slots stay held.
#[test]
fn queued_child_cancelled_before_start_leaves_queue_and_parent_returns() {
    run_test(async {
        let caller = "caller-g24";
        let child = "child-g24";
        // The child sits in the queue: Queued in DB + active map, no slot.
        seed_sessions(caller, child, SessionStatus::Queued).await;

        let gate = Arc::new(two_slot_gate());
        let third = gate
            .acquire_active_agent()
            .await
            .expect("third-party permit");
        caller_permit(&gate, caller).await;

        // The child's slot acquire is queued: both active slots (caller +
        // third party) are taken, so this future cannot complete.
        let gate_for_child = Arc::clone(&gate);
        let active_for_child = active_map();
        let child_acquire = rt().spawn(async move {
            acquire_queued_permit(&gate_for_child, &active_for_child, child).await
        });
        // Event-based observation: one yield on the current-thread runtime
        // would be needed for a completion probe, so instead assert the
        // queue state directly — the gate has no free active slot.
        assert!(
            gate.try_acquire_active_agent().is_none(),
            "precondition: gate must be full so the child stays queued"
        );

        // Production cancel of a Queued child cancels its token; the queued
        // acquire must abort and the child must leave the queue.
        let child_token = {
            let active = active_map();
            let active = active.read().await;
            active
                .get(child)
                .expect("child in active map")
                .cancellation_token
                .clone()
        };
        child_token.cancel();
        let child_result = child_acquire.await.expect("child acquire join");
        assert!(
            matches!(child_result, Err(QueuedPermitError::Cancelled)),
            "G2.4: a child cancelled while queued must abort its slot acquire with Cancelled"
        );

        // Mirror the production end-state of cancelling a Queued child: the
        // session ends Idle. (Synthetic step: the full `cancel_workflow`
        // path needs the AppHandle-bound manager and proxy registry, which
        // is exactly what G2.2 removed from this harness.)
        session_repo()
            .update_status(child, SessionStatus::Idle, None)
            .await
            .expect("child ends idle");
        {
            let map = active_map();
            let mut active = map.write().await;
            if let Some(session) = active.get_mut(child) {
                session.metadata.status = SessionStatus::Idle;
            }
        }
        get_session_bus().notify_status_change(child);

        // The parent's wait completes with the child's Idle (cancelled-end)
        // snapshot while the third party still holds its slot.
        let repo: Arc<dyn SessionRepository> = session_repo();
        let active = active_map();
        let deps = DelegatedWaitDeps {
            gate: &gate,
            active_sessions: &active,
            session_repo: &repo,
        };
        let (session, _) = run_delegated_wait(&deps, caller, child, 30)
            .await
            .expect("parent wait must complete after the queued child was cancelled");
        assert_eq!(extract_status(&session), "idle");
        assert!(
            caller_permit_held(caller).await,
            "the parent must resume with its permit restored"
        );
        assert!(
            gate.try_acquire_active_agent().is_none(),
            "third-party slot must still be held after the parent returned"
        );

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
