use sea_orm::{ConnectionTrait, DatabaseConnection, Statement, Value};
use std::io;

use super::identity::{current_identity, now_ms};
use super::queries::live_owners;
use super::store::{init_with, store, INSERT_OWNER};
use super::*;

/// One temp-file database, migrated once, shared by every ownership test
/// in this binary: the store is a process-wide `OnceLock`, so all tests
/// must agree on one database. Session ids are unique, so isolation holds.
pub(crate) async fn shared_test_store() -> DatabaseConnection {
    static DB: tokio::sync::OnceCell<DatabaseConnection> = tokio::sync::OnceCell::const_new();
    DB.get_or_init(|| async {
        crate::lifecycle::database::register_sqlite_vec();
        use std::str::FromStr;
        // A real temp file, not `:memory:`: every `#[tokio::test]` owns its
        // own runtime, and an in-memory database dies with the connections
        // opened on the runtime that created it — the next test would then
        // see an empty database. One file, named per process, survives all
        // of them. Foreign keys stay off so ownership rows may reference
        // synthetic session ids the store's contract does not require.
        let path = std::env::temp_dir().join(format!(
            "libragent_ownership_test_{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let opts = sea_orm::sqlx::sqlite::SqliteConnectOptions::from_str(
            &crate::utils::sqlite::format_sqlite_url(&path.to_string_lossy()),
        )
        .expect("sqlite test url should parse")
        .foreign_keys(false)
        .create_if_missing(true);
        let sqlx_pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .expect("sqlite should connect for ownership tests");
        let db: DatabaseConnection =
            sea_orm::SqlxSqliteConnector::from_sqlx_sqlite_pool(sqlx_pool).into();
        use migration::MigratorTrait;
        migration::Migrator::up(&db, None)
            .await
            .expect("migrations should run for ownership tests");
        // Deterministic, not via connect options: the `foreign_keys(false)`
        // builder is not honored by this sqlx build, and the store's tests
        // insert ownership rows for synthetic session ids by design.
        db.execute(sea_orm::Statement::from_string(
            db.get_database_backend(),
            "PRAGMA foreign_keys = OFF".to_string(),
        ))
        .await
        .expect("disabling foreign keys should land");
        init_with(db.clone(), current_identity());
        db
    })
    .await
    .clone()
}

/// A run identity that reads as a live *other* process: a distinct run id
/// on this machine's pid with the current OS start marker.
pub(crate) fn live_foreign_identity() -> RunIdentity {
    let pid = std::process::id();
    RunIdentity {
        run_id: format!("foreign-{}", uuid::Uuid::new_v4()),
        pid,
        started_marker: crate::utils::process::process_start_marker(pid).unwrap_or(0),
    }
}

/// Move a row's heartbeat past the stale cutoff, as a hung owner's would
/// be after its ownership timeout elapsed.
pub(crate) async fn backdate_row(db: &DatabaseConnection, session_id: &str) {
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        "UPDATE session_ownership SET heartbeat_at = ? WHERE session_id = ?",
        [
            Value::from(now_ms() - STALE_AFTER.as_millis() as i64 - 1_000),
            Value::from(session_id),
        ],
    );
    db.execute(stmt).await.expect("backdate should land");
}

#[test]
fn an_attachment_header_is_refused_and_none_passes() {
    assert!(reject_attachment_header(None).is_ok());
    for header in ["host", "fabricated-id"] {
        let (status, message) =
            reject_attachment_header(Some(header)).expect_err("any header is refused");
        assert_eq!(status, warp::http::StatusCode::BAD_REQUEST, "{header}");
        assert!(message.contains("not supported"), "{message}");
    }
}

fn unique(tag: &str) -> String {
    format!("{tag}-{}", uuid::Uuid::new_v4())
}

#[tokio::test]
async fn a_second_run_is_refused_while_the_owner_is_live() {
    let db = shared_test_store().await;
    let session = unique("session");
    let first = live_foreign_identity();
    let second = live_foreign_identity();

    claim_by(&db, &first, &session).await.expect("first claim");
    let err = claim_by(&db, &second, &session)
        .await
        .expect_err("the second run must be refused");
    assert!(err.contains(&session));
    assert!(err.contains(OPEN_ELSEWHERE_MESSAGE));
    // The holder keeps entering freely.
    claim_by(&db, &first, &session).await.expect("re-enter");
    assert_eq!(
        owner_of(&db, &session).await.as_deref(),
        Some(first.run_id.as_str())
    );
}

#[tokio::test]
async fn a_stale_heartbeat_loses_the_lock() {
    let db = shared_test_store().await;
    let session = unique("session");
    let holder = live_foreign_identity();
    let successor = live_foreign_identity();

    claim_by(&db, &holder, &session).await.expect("claim");
    backdate_row(&db, &session).await;
    claim_by(&db, &successor, &session)
        .await
        .expect("a stale owner loses the lock");
    assert_eq!(
        owner_of(&db, &session).await.as_deref(),
        Some(successor.run_id.as_str())
    );
}

#[tokio::test]
async fn a_dead_owner_pid_loses_the_lock_immediately() {
    // A pid far above every real pid (and above `pid_t`'s range, which
    // the probe rejects without ever signalling): the probe reads the
    // row's owner as definitively gone, so the lock is taken over
    // without waiting for the heartbeat to lapse.
    let db = shared_test_store().await;
    let session = unique("session");
    let crashed = RunIdentity {
        run_id: unique("run"),
        pid: 1 << 31,
        started_marker: 0,
    };
    claim_by(&db, &crashed, &session)
        .await
        .expect("claim records the crashed owner");
    claim_by(&db, &live_foreign_identity(), &session)
        .await
        .expect("a definitively dead pid loses the lock at once");
}

#[tokio::test]
async fn pid_reuse_is_refused_despite_a_fresh_heartbeat() {
    let own_start = crate::utils::process::process_start_marker(std::process::id());
    let Some(own_start) = own_start else {
        return; // platform without a start-marker probe
    };
    let db = shared_test_store().await;
    let session = unique("session");

    // A row that recorded this pid under an earlier lifetime: the OS
    // handed the pid to us, so the recorded owner is gone.
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        INSERT_OWNER,
        [
            Value::from(session.as_str()),
            Value::from("reused-run"),
            Value::from(std::process::id() as i64),
            Value::from(own_start - 1_000_000),
            Value::from(now_ms()),
        ],
    );
    db.execute(stmt).await.expect("insert reused-owner row");

    claim_by(&db, &live_foreign_identity(), &session)
        .await
        .expect("pid reuse releases the stale row");
}

#[tokio::test]
async fn release_by_frees_the_row_for_another_run() {
    let db = shared_test_store().await;
    let session = unique("session");
    let holder = live_foreign_identity();
    let successor = live_foreign_identity();

    claim_by(&db, &holder, &session).await.expect("claim");
    release_by(&db, &holder, &session).await;
    assert_eq!(owner_of(&db, &session).await, None);
    claim_by(&db, &successor, &session)
        .await
        .expect("claim after release");
}

#[tokio::test]
async fn heartbeat_keeps_owned_locks_and_reports_takeovers() {
    let db = shared_test_store().await;
    let session = unique("session");

    // Claim through the store identity so the local claimed set is fed.
    claim(&session).await.expect("store claim");
    let run_id = store().expect("store").identity.run_id.clone();

    // Steal the row behind the owner's back, as a takeover would.
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        "UPDATE session_ownership SET owner_run = ? WHERE session_id = ?",
        [Value::from("thief-run"), Value::from(session.as_str())],
    );
    db.execute(stmt).await.expect("steal row");

    let lost = heartbeat_once(&db, &run_id).await.expect("heartbeat");
    assert_eq!(lost, vec![session.clone()], "the takeover is reported");
    assert!(
        heartbeat_once(&db, &run_id).await.unwrap().is_empty(),
        "a reported loss is not reported twice"
    );
}

#[tokio::test]
async fn the_list_views_separate_foreign_from_own_live_rows() {
    let db = shared_test_store().await;
    let ours = unique("session");
    let foreign = unique("session");
    let free = unique("session");

    claim(&ours).await.expect("store claim");
    claim_by(&db, &live_foreign_identity(), &foreign)
        .await
        .expect("foreign claim");

    let all = vec![ours.clone(), foreign.clone(), free.clone()];

    // GUI view: only foreign live owners are "open elsewhere".
    let open = open_elsewhere_ids(&all).await;
    assert_eq!(open, [foreign.clone()].into_iter().collect());

    // External caller view: any live owner, this backend's own included.
    let live = live_owned_ids(&all).await;
    assert_eq!(live, [ours, foreign].into_iter().collect());
}

#[tokio::test]
async fn a_page_of_own_rows_never_calls_the_liveness_probe() {
    // #2856 G1.2: a list of sessions owned by this run must not probe
    // at all. The injected probe panics, so any probe call fails the
    // test through the panic, not a flaky assertion.
    let db = shared_test_store().await;
    let ours = unique("session");
    claim(&ours).await.expect("store claim");
    let run_id = store().expect("store").identity.run_id.clone();

    fn poisoned_probe(_pid: u32) -> io::Result<bool> {
        panic!("the liveness probe must not run for rows owned by this run");
    }

    let live = live_owners(&db, &run_id, &[ours.clone()], poisoned_probe).await;
    assert_eq!(
        live.get(&ours).map(String::as_str),
        Some(run_id.as_str()),
        "our own row is live without a probe"
    );
}

#[tokio::test]
async fn a_stale_foreign_row_is_not_live_in_the_list_views() {
    let db = shared_test_store().await;
    let foreign = unique("session");
    claim_by(&db, &live_foreign_identity(), &foreign)
        .await
        .expect("foreign claim");
    backdate_row(&db, &foreign).await;

    assert!(open_elsewhere_ids(&[foreign.clone()]).await.is_empty());
    assert!(live_owned_ids(&[foreign]).await.is_empty());
}

#[tokio::test]
async fn a_dead_owner_row_is_swept_after_the_list_view_probes_it() {
    // #2882: a proven-dead ownership row used to stay in the database
    // forever, so every later list render — and every app start —
    // probed the same dead pid again. The first list view that proves
    // the owner gone must remove the row.
    let db = shared_test_store().await;
    let session = unique("session");
    let dead_run = unique("run");
    // A pid far above every real pid: the probe proves it gone at once
    // (same stand-in as `a_dead_owner_pid_loses_the_lock_immediately`).
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        INSERT_OWNER,
        [
            Value::from(session.as_str()),
            Value::from(dead_run.as_str()),
            Value::from(1i64 << 31),
            Value::from(0i64),
            Value::from(now_ms()),
        ],
    );
    db.execute(stmt).await.expect("insert dead-owner row");

    let live = live_owned_ids(&[session.clone()]).await;
    assert!(
        live.is_empty(),
        "the proven-dead owner must not count as live: {live:?}"
    );

    let row = db
        .query_one(Statement::from_sql_and_values(
            db.get_database_backend(),
            "SELECT COUNT(*) AS c FROM session_ownership WHERE session_id = ?",
            [Value::from(session.as_str())],
        ))
        .await
        .expect("count ownership rows")
        .expect("COUNT always returns a row");
    let remaining: i64 = row.try_get("", "c").expect("count readable");
    assert_eq!(
        remaining, 0,
        "the proven-dead row must be swept so later starts do not re-probe it (#2882)"
    );
}
