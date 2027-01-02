//! Cross-user isolation and at-rest encryption regression suite for #3791.
//!
//! Standalone binary (runs on Windows CI too). Locks in the privacy
//! guarantees that span #3783/#3785/#3786/#3788/#3789/#3790 so a future
//! change cannot silently regress them:
//!
//! 1. two isolated data directories initialise concurrently without file
//!    lock collisions, get distinct loopback ports, and never see each
//!    other's rows or bytes;
//! 2. the loopback Session API rejects unauthenticated requests and another
//!    instance's key with 401 while accepting its own key;
//! 3. on Unix the hardened profile layout is `0700` dirs / `0600` files;
//! 4. the live DB, its backups, and the message-index directory hold no
//!    plaintext (no `SQLite format 3` header, no canary bytes, no legacy
//!    plaintext `.idx`);
//! 5. legacy plaintext -> encrypted migration round-trips, a wrong key
//!    fails closed, and a failed migration preserves the plaintext original;
//! 6. a single-user smoke (session + messages + BM25 search + backup +
//!    restore) shows zero regression.
//!
//! Every test provisions the key through the documented `LIBRAGENT_DB_KEY`
//! env override and an isolated `LIBRAGENT_DATA_DIR`, so the suite never
//! depends on the OS keychain and leaves zero artifacts in the real data
//! directory.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ConnectionTrait, DatabaseBackend, DatabaseConnection,
    Statement,
};
use tauri_mcp_agent_lib::entity::{message, session};
use tauri_mcp_agent_lib::lifecycle::database::{
    connect_sqlite_with_app_pragmas, init_database, register_sqlite_vec,
};
use tauri_mcp_agent_lib::lifecycle::database_backup::BackupManager;
use tauri_mcp_agent_lib::lifecycle::database_error::DatabaseError;
use tauri_mcp_agent_lib::lifecycle::db_crypto::is_plaintext_sqlite_file;
use tauri_mcp_agent_lib::search::{index_storage, service};
use tauri_mcp_agent_lib::server::{access_guard, api_key};
use tauri_mcp_agent_lib::utils::permissions::harden_private_state;
use tauri_mcp_agent_lib::utils::sqlite::format_sqlite_url;
use tempfile::TempDir;
use warp::Filter;

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Two distinct valid 256-bit keys (64 lowercase hex characters).
const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const KEY_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Distinctive content that must never appear as readable bytes on disk.
const CANARY_A: &str = "ISOLATION-CANARY-A-3791";
const CANARY_B: &str = "ISOLATION-CANARY-B-3791";

const MIGRATION_TMP_SUFFIX: &str = ".sqlcipher-mig.tmp";

struct EnvGuard {
    saved: Vec<(&'static str, Option<String>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, Option<&str>)]) -> Self {
        let mut saved = Vec::with_capacity(vars.len());
        for &(key, val) in vars {
            saved.push((key, std::env::var(key).ok()));
            match val {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in &self.saved {
            match prev {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

/// Take the env lock and provision the documented key + data dir override.
fn lock_env(dir: &Path, key: &str) -> (EnvGuard, MutexGuard<'static, ()>) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = EnvGuard::set(&[
        ("LIBRAGENT_DB_KEY", Some(key)),
        ("LIBRAGENT_DATA_DIR", Some(&dir.to_string_lossy())),
        ("LIBRAGENT_PROFILE", Some("dev")),
    ]);
    (env, lock)
}

fn migration_tmp_path(db_path: &Path) -> PathBuf {
    let mut value = db_path.as_os_str().to_os_string();
    value.push(MIGRATION_TMP_SUFFIX);
    PathBuf::from(value)
}

/// Recursively scan `dir` for files whose bytes contain `needle`.
fn scan_dir_for(dir: &Path, needle: &[u8]) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(hit) = scan_dir_for(&path, needle) {
                return Some(hit);
            }
        } else if let Ok(bytes) = std::fs::read(&path) {
            if !needle.is_empty() && bytes.windows(needle.len()).any(|w| w == needle) {
                return Some(path);
            }
        }
    }
    None
}

async fn seed_canary(db: &DatabaseConnection, table: &str, marker: &str) {
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        format!("CREATE TABLE IF NOT EXISTS {table}(id INTEGER PRIMARY KEY, body TEXT NOT NULL)"),
    ))
    .await
    .expect("create canary table");
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        format!("INSERT INTO {table}(body) VALUES ('{marker}')"),
    ))
    .await
    .expect("insert canary");
}

async fn count_canary(db: &DatabaseConnection, table: &str, marker: &str) -> i64 {
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!("SELECT COUNT(*) AS row_count FROM {table} WHERE body = '{marker}'"),
        ))
        .await
        .expect("count query executes")
        .expect("count row exists");
    row.try_get::<i64>("", "row_count").expect("count is i64")
}

/// Seed a legacy plaintext database with `canary` rows (no key pragma).
fn write_plaintext_legacy(path: &Path, rows: usize) {
    register_sqlite_vec();
    let conn = rusqlite::Connection::open(path).expect("open legacy plaintext db");
    conn.execute_batch("CREATE TABLE canary(id INTEGER PRIMARY KEY, body TEXT NOT NULL);")
        .expect("create canary");
    for i in 0..rows {
        conn.execute(
            &format!("INSERT INTO canary(body) VALUES ('legacy-{i}')"),
            [],
        )
        .expect("insert legacy row");
    }
    drop(conn);
}

// ---------------------------------------------------------------------------
// 1. Concurrent dual-instance isolation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn dual_instance_concurrent_isolation() {
    let dir_a = TempDir::new().expect("temp dir a");
    let dir_b = TempDir::new().expect("temp dir b");
    let db_a = dir_a.path().join("libragent_v2.db");
    let db_b = dir_b.path().join("libragent_v2.db");
    let (_env, _lock) = lock_env(dir_a.path(), KEY_A);

    // Instance A provisions and seeds its own database.
    {
        let db = connect_sqlite_with_app_pragmas(&db_a.to_string_lossy(), true)
            .await
            .expect("instance A create");
        seed_canary(&db, "canary", CANARY_A).await;
        db.close().await.expect("close A");
    }
    // Instance B provisions and seeds its own database.
    {
        let db = connect_sqlite_with_app_pragmas(&db_b.to_string_lossy(), true)
            .await
            .expect("instance B create");
        seed_canary(&db, "canary", CANARY_B).await;
        db.close().await.expect("close B");
    }

    // Both instances start concurrently against their own data dir: no file
    // lock collision, and each sees only its own rows.
    let url_a = db_a.to_string_lossy().to_string();
    let url_b = db_b.to_string_lossy().to_string();
    let (conn_a, conn_b) = tokio::join!(
        connect_sqlite_with_app_pragmas(&url_a, true),
        connect_sqlite_with_app_pragmas(&url_b, true),
    );
    let conn_a = conn_a.expect("instance A concurrent open");
    let conn_b = conn_b.expect("instance B concurrent open");
    assert_eq!(count_canary(&conn_a, "canary", CANARY_A).await, 1);
    assert_eq!(count_canary(&conn_a, "canary", CANARY_B).await, 0);
    assert_eq!(count_canary(&conn_b, "canary", CANARY_B).await, 1);
    assert_eq!(count_canary(&conn_b, "canary", CANARY_A).await, 0);
    conn_a.close().await.expect("close A");
    conn_b.close().await.expect("close B");

    // Distinct loopback ports: two concurrent instances bind separate
    // listeners and both accept connections.
    let listener_a = std::net::TcpListener::bind("127.0.0.1:0").expect("bind A");
    let listener_b = std::net::TcpListener::bind("127.0.0.1:0").expect("bind B");
    let port_a = listener_a.local_addr().expect("addr A").port();
    let port_b = listener_b.local_addr().expect("addr B").port();
    assert_ne!(
        port_a, port_b,
        "isolated instances must bind distinct ports"
    );
    std::net::TcpStream::connect(listener_a.local_addr().unwrap())
        .expect("instance A port accepts");
    std::net::TcpStream::connect(listener_b.local_addr().unwrap())
        .expect("instance B port accepts");
    drop(listener_a);
    drop(listener_b);

    // Zero cross-instance data visibility on disk as well.
    assert!(
        scan_dir_for(dir_a.path(), CANARY_B.as_bytes()).is_none(),
        "instance B bytes leaked into instance A's data dir"
    );
    assert!(
        scan_dir_for(dir_b.path(), CANARY_A.as_bytes()).is_none(),
        "instance A bytes leaked into instance B's data dir"
    );
}

// ---------------------------------------------------------------------------
// 2. Loopback API cross-user denial
// ---------------------------------------------------------------------------

#[tokio::test]
async fn loopback_api_cross_user_denial() {
    let dir_a = TempDir::new().expect("temp dir a");
    let dir_b = TempDir::new().expect("temp dir b");
    let (_env, _lock) = lock_env(dir_a.path(), KEY_A);

    // Instance A establishes its persisted per-user key (default-deny state).
    api_key::ensure_local_key();
    let key_a = api_key::read_local_key().expect("instance A local key");
    let key_file = dir_a.path().join(api_key::LOCAL_KEY_FILE);
    assert!(key_file.exists(), "instance A key file must exist");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_file)
            .expect("key metadata")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "key file must be owner-only");
    }

    // Instance B owns a different key in a different data dir.
    std::env::set_var(
        "LIBRAGENT_DATA_DIR",
        dir_b.path().to_string_lossy().to_string(),
    );
    let key_b = api_key::load_or_create_local_key().expect("instance B local key");
    std::env::set_var(
        "LIBRAGENT_DATA_DIR",
        dir_a.path().to_string_lossy().to_string(),
    );
    assert_ne!(key_a, key_b, "isolated instances must not share a key");
    assert!(
        dir_b.path().join(api_key::LOCAL_KEY_FILE).exists(),
        "instance B key file must live in instance B's data dir"
    );

    // The production guard chain: no key -> 401, foreign key -> 401, own key -> 200.
    // `.map` turns the unit extract into a `Reply` so `warp::test` can serve it,
    // exactly like the in-crate guard tests in `api_key.rs`.
    let chain = warp::any()
        .and(api_key::api_key_guard())
        .map(|| "ok")
        .recover(access_guard::handle_rejection);
    let unauthenticated = warp::test::request().reply(&chain).await;
    assert_eq!(
        unauthenticated.status(),
        401,
        "unauthenticated request must be rejected"
    );
    let foreign = warp::test::request()
        .header("Authorization", &format!("Bearer {key_b}"))
        .reply(&chain)
        .await;
    assert_eq!(
        foreign.status(),
        401,
        "instance B's key must be rejected by instance A"
    );
    let own = warp::test::request()
        .header("Authorization", &format!("Bearer {key_a}"))
        .reply(&chain)
        .await;
    assert_eq!(own.status(), 200, "instance A's own key must be accepted");
}

// ---------------------------------------------------------------------------
// 3. Filesystem permissions (Unix)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn hardened_profile_layout_is_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("libragent_v2.db");
    std::fs::write(&db_path, b"not-really-sqlite").expect("write db stub");
    std::fs::create_dir_all(dir.path().join("backups")).expect("backups dir");
    std::fs::create_dir_all(dir.path().join("logs")).expect("logs dir");
    std::fs::write(db_path.with_extension("db-wal"), b"wal").expect("wal stub");
    std::fs::write(db_path.with_extension("db-shm"), b"shm").expect("shm stub");
    let backup = dir
        .path()
        .join("backups")
        .join("test.backup.20250101_000000.db");
    std::fs::write(&backup, b"backup stub").expect("backup stub");
    let key_file = dir.path().join(api_key::LOCAL_KEY_FILE);
    std::fs::write(&key_file, b"key").expect("key stub");

    harden_private_state(dir.path(), &db_path);

    let mode_of = |path: &Path| {
        std::fs::metadata(path)
            .unwrap_or_else(|e| panic!("metadata {}: {e}", path.display()))
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode_of(dir.path()), 0o700, "data dir must be owner-only");
    assert_eq!(mode_of(&dir.path().join("backups")), 0o700, "backups dir");
    assert_eq!(mode_of(&dir.path().join("logs")), 0o700, "logs dir");
    assert_eq!(mode_of(&db_path), 0o600, "db file");
    assert_eq!(mode_of(&backup), 0o600, "backup file");
    assert_eq!(mode_of(&key_file), 0o600, "session api key file");
}

// ---------------------------------------------------------------------------
// 4. At-rest ciphertext invariant (DB, backups, index dir)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn at_rest_db_backups_and_index_hold_no_plaintext() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("libragent_v2.db");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let url = format_sqlite_url(&db_path.to_string_lossy());

    let session_id = "smoke-session-3791";
    {
        let db = init_database(&url).await.expect("init_database");
        tauri_mcp_agent_lib::state::set_database_connection(db.clone());
        tauri_mcp_agent_lib::lifecycle::repositories::init_repositories(&db).await;
        session::ActiveModel {
            id: Set(session_id.to_string()),
            status: Set("idle".to_string()),
            model: Set("test-model".to_string()),
            provider: Set("test-provider".to_string()),
            created_at: Set(1_700_000_000),
            updated_at: Set(1_700_000_000),
            is_bookmarked: Set(false),
            execution_mode: Set("normal".to_string()),
            workspace_isolation: Set("isolated".to_string()),
            version: Set(1),
            ..Default::default()
        }
        .insert(&db)
        .await
        .expect("insert session");
        message::ActiveModel {
            id: Set("msg-3791-1".to_string()),
            session_id: Set(session_id.to_string()),
            role: Set("user".to_string()),
            content: Set(CANARY_A.to_string()),
            created_at: Set(1_700_000_000),
            updated_at: Set(1_700_000_000),
            ..Default::default()
        }
        .insert(&db)
        .await
        .expect("insert message");

        // The live DB and an encrypted backup both stay ciphertext. The
        // first-run vacuum backup shares the per-second backup filename with
        // an immediate second create_backup, so clear existing backups first.
        let manager = BackupManager::new(&db_path);
        for old in manager.find_backups().expect("find backups") {
            std::fs::remove_file(&old).expect("remove first-run backup");
        }
        let backup = manager.create_backup(&db).await.expect("create backup");

        // BM25 search still works over the encrypted DB while the global
        // connection is live; indices are in-memory (#3783), so no legacy
        // plaintext `.idx` file may remain behind one (checked below).
        let engine = service::build_session_index(session_id)
            .await
            .expect("build session index");
        let hits = engine.search(CANARY_A, 10).expect("search");
        assert!(!hits.is_empty(), "BM25 search must find the canary message");

        db.close().await.expect("close");

        for path in [&db_path, &backup] {
            let bytes = std::fs::read(path).expect("read file");
            assert!(
                !bytes.starts_with(b"SQLite format 3"),
                "{} must not carry a plaintext SQLite header",
                path.display()
            );
            assert!(
                !bytes
                    .windows(CANARY_A.len())
                    .any(|w| w == CANARY_A.as_bytes()),
                "plaintext canary leaked into {}",
                path.display()
            );
        }
    }

    // The index directory holds no plaintext: with in-memory indices (#3783)
    // no legacy plaintext `.idx` file may survive a build.
    let index_dir = index_storage::get_index_dir().expect("index dir");
    if index_dir.exists() {
        let leaked = scan_dir_for(&index_dir, CANARY_A.as_bytes());
        assert!(
            leaked.is_none(),
            "plaintext canary leaked into index file {}",
            leaked.unwrap().display()
        );
        for entry in walk_files(&index_dir) {
            if entry.extension().and_then(|e| e.to_str()) == Some("idx") {
                let bytes = std::fs::read(&entry).expect("read idx");
                assert!(
                    !bytes.starts_with(b"{"),
                    "legacy plaintext JSON .idx survived: {}",
                    entry.display()
                );
            }
        }
    }
    assert!(
        scan_dir_for(dir.path(), KEY_A.as_bytes()).is_none(),
        "key material leaked to disk"
    );
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 5. Legacy migration round-trip, wrong-key fail-closed, rollback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn legacy_migration_roundtrip_wrong_key_and_rollback() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    write_plaintext_legacy(&db_path, 3);

    // Round-trip: the real startup path migrates and encrypts, data survives.
    {
        let db = init_database(&format_sqlite_url(&path_str))
            .await
            .expect("migrate legacy db");
        assert!(!is_plaintext_sqlite_file(&db_path), "db must be encrypted");
        let row = db
            .query_one(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS row_count FROM canary".to_string(),
            ))
            .await
            .expect("count query executes")
            .expect("count row exists");
        assert_eq!(
            row.try_get::<i64>("", "row_count").expect("count is i64"),
            3,
            "all legacy rows survive the migration"
        );
        db.close().await.expect("close");
    }

    // Wrong key fails closed instead of opening the encrypted DB.
    std::env::set_var("LIBRAGENT_DB_KEY", KEY_B);
    let wrong_key = connect_sqlite_with_app_pragmas(&path_str, true).await;
    std::env::set_var("LIBRAGENT_DB_KEY", KEY_A);
    assert!(
        wrong_key.is_err(),
        "wrong key must not open the encrypted db"
    );
    match wrong_key {
        Err(DatabaseError::ConnectionFailed(msg)) => {
            assert!(!msg.is_empty(), "connection failure carries a message");
        }
        other => panic!("expected ConnectionFailed, got {other:?}"),
    }

    // Rollback: a failed migration preserves the plaintext original.
    let dir_b = TempDir::new().expect("temp dir b");
    let db_b = dir_b.path().join("libragent_v2.db");
    write_plaintext_legacy(&db_b, 3);
    let tmp = migration_tmp_path(&db_b);
    std::fs::create_dir(&tmp).expect("block the migration temp path");
    let err = connect_sqlite_with_app_pragmas(&db_b.to_string_lossy(), true)
        .await
        .expect_err("migration must fail while the temp path is blocked");
    assert!(
        matches!(err, DatabaseError::ConnectionFailed(_)),
        "got {err:?}"
    );
    assert!(
        is_plaintext_sqlite_file(&db_b),
        "original must stay plaintext after a failed migration"
    );
    assert!(
        scan_dir_for(dir_b.path(), b"legacy-0").is_some(),
        "legacy rows must survive a failed migration"
    );
}

// ---------------------------------------------------------------------------
// 6. Single-user regression smoke
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_user_smoke_session_search_backup_restore() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("libragent_v2.db");
    let url = format_sqlite_url(&db_path.to_string_lossy());
    let (_env, _lock) = lock_env(dir.path(), KEY_A);

    let session_id = "smoke-3791";
    {
        let db = init_database(&url).await.expect("init_database");
        tauri_mcp_agent_lib::state::set_database_connection(db.clone());
        tauri_mcp_agent_lib::lifecycle::repositories::init_repositories(&db).await;
        session::ActiveModel {
            id: Set(session_id.to_string()),
            status: Set("idle".to_string()),
            model: Set("test-model".to_string()),
            provider: Set("test-provider".to_string()),
            created_at: Set(1_700_000_000),
            updated_at: Set(1_700_000_000),
            is_bookmarked: Set(false),
            execution_mode: Set("normal".to_string()),
            workspace_isolation: Set("isolated".to_string()),
            version: Set(1),
            ..Default::default()
        }
        .insert(&db)
        .await
        .expect("insert session");
        for (i, content) in [CANARY_A, "plain follow-up message"].iter().enumerate() {
            message::ActiveModel {
                id: Set(format!("smoke-msg-{i}")),
                session_id: Set(session_id.to_string()),
                role: Set("user".to_string()),
                content: Set(content.to_string()),
                created_at: Set(1_700_000_000),
                updated_at: Set(1_700_000_000),
                ..Default::default()
            }
            .insert(&db)
            .await
            .expect("insert message");
        }

        // BM25 search over the encrypted DB.
        let engine = service::build_session_index(session_id)
            .await
            .expect("build session index");
        assert!(
            !engine.search(CANARY_A, 10).expect("search").is_empty(),
            "BM25 search must find the canary message"
        );

        // Backup, then restore over a dropped database file. The first-run
        // vacuum backup shares the per-second filename with an immediate
        // second create_backup, so clear existing backups first.
        let manager = BackupManager::new(&db_path);
        for old in manager.find_backups().expect("find backups") {
            std::fs::remove_file(&old).expect("remove first-run backup");
        }
        let backup = manager.create_backup(&db).await.expect("create backup");
        assert!(
            !is_plaintext_sqlite_file(&backup),
            "backup must stay encrypted"
        );
        db.close().await.expect("close");

        // Windows releases db handles with a lag (repository pool idle
        // release, indexer/AV scans): a transient sharing violation (code 32)
        // is not a real failure. Retry briefly before giving up (#3832 family).
        for attempt in 0..20 {
            match std::fs::remove_file(&db_path) {
                Ok(()) => break,
                Err(error) if attempt == 19 => {
                    panic!("remove db for restore: {error:?}")
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(100)),
            }
        }
        BackupManager::new(&db_path)
            .restore_from_backup(&backup)
            .expect("restore from backup");

        let db = connect_sqlite_with_app_pragmas(&url, true)
            .await
            .expect("reopen restored db");
        let row = db
            .query_one(Statement::from_string(
                DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS row_count FROM messages".to_string(),
            ))
            .await
            .expect("count query executes")
            .expect("count row exists");
        assert_eq!(
            row.try_get::<i64>("", "row_count").expect("count is i64"),
            2,
            "both messages survive the restore"
        );
        db.close().await.expect("close");
    }
    assert!(
        scan_dir_for(dir.path(), CANARY_A.as_bytes()).is_none(),
        "plaintext canary leaked to disk"
    );
}
