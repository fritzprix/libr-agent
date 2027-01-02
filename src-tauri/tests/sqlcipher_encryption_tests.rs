//! SQLCipher encryption-at-rest coverage for issue #3789.
//!
//! Standalone binary (runs on Windows CI too). Every test provisions the key
//! through the documented `LIBRAGENT_DB_KEY` env override, so the suite never
//! depends on OS keychain availability.
//!
//! Covers the acceptance criteria:
//! - a fresh `libragent_v2.db` does not start with `SQLite format 3` and holds
//!   no readable plaintext content (or key material) on disk;
//! - a wrong key fails closed with a clear recovery hint;
//! - legacy plaintext → encrypted migration reaches row-count and
//!   virtual-table parity, leaves no temp/WAL leftovers, and a failed
//!   migration preserves the plaintext original;
//! - `VACUUM INTO` copies (backups, headless write-back) stay encrypted;
//! - the real startup path (`init_database`) migrates a legacy profile DB and
//!   its first-run backups are encrypted too.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use sea_orm::{ConnectionTrait, DatabaseBackend, DatabaseConnection, Statement};
use tauri_mcp_agent_lib::lifecycle::database::{
    connect_sqlite_with_app_pragmas, init_database, register_sqlite_vec,
};
use tauri_mcp_agent_lib::lifecycle::database_error::DatabaseError;
use tauri_mcp_agent_lib::lifecycle::db_crypto::{
    apply_key_pragma_if_encrypted, is_plaintext_sqlite_file,
};
use tauri_mcp_agent_lib::utils::sqlite::format_sqlite_url;
use tempfile::TempDir;

static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Two distinct valid 256-bit keys (64 lowercase hex characters).
const KEY_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const KEY_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

/// Distinctive content that must never appear as readable bytes on disk.
const CANARY: &str = "SECRETMARKER-3789-plaintext-canary";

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

/// Take the env lock and provision the documented key supply for `dir`.
/// Bind the result as `let (_env, _lock) = ...` so the env guard is restored
/// before the lock is released.
fn lock_env(dir: &Path, key: &str) -> (EnvGuard, MutexGuard<'static, ()>) {
    let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir_str = dir.to_string_lossy().to_string();
    let env = EnvGuard::set(&[
        ("LIBRAGENT_DB_KEY", Some(key)),
        ("LIBRAGENT_DATA_DIR", Some(&dir_str)),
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

/// Seed a legacy plaintext database: three `canary` rows plus an optional
/// `vec0` virtual table (the sqlite-vec auto-extension is process-wide, so
/// the creating connection sees it too).
fn write_plaintext_legacy(path: &Path, with_vec: bool) {
    register_sqlite_vec();
    let conn = rusqlite::Connection::open(path).expect("open legacy plaintext db");
    conn.execute_batch(&format!(
        "CREATE TABLE canary(id INTEGER PRIMARY KEY, body TEXT NOT NULL);
         INSERT INTO canary(body) VALUES ('alpha'), ('beta'), ('{CANARY}');"
    ))
    .expect("seed legacy rows");
    if with_vec {
        conn.execute_batch("CREATE VIRTUAL TABLE vec_items USING vec0(embedding float[4]);")
            .expect("seed vec0 virtual table");
    }
    drop(conn);
    assert!(
        is_plaintext_sqlite_file(path),
        "legacy fixture must start as plaintext"
    );
}

async fn count_rows(db: &DatabaseConnection, table: &str) -> i64 {
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!("SELECT COUNT(*) AS row_count FROM {table}"),
        ))
        .await
        .expect("count query executes")
        .expect("count row exists");
    row.try_get::<i64>("", "row_count").expect("count is i64")
}

fn sqlite_count(path: &Path) -> i64 {
    let conn = rusqlite::Connection::open(path).expect("open for count");
    conn.query_row("SELECT COUNT(*) FROM canary", [], |row| row.get(0))
        .expect("count canary")
}

async fn seed_canary(db: &DatabaseConnection, marker: &str) {
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        "CREATE TABLE canary(id INTEGER PRIMARY KEY, body TEXT NOT NULL)".to_string(),
    ))
    .await
    .expect("create canary");
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        format!("INSERT INTO canary(body) VALUES ('{marker}')"),
    ))
    .await
    .expect("insert canary");
}

#[tokio::test]
async fn fresh_database_is_encrypted_and_holds_no_plaintext() {
    let dir = TempDir::new().expect("temp dir");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();

    {
        let db = connect_sqlite_with_app_pragmas(&path_str, true)
            .await
            .expect("fresh connect");
        seed_canary(&db, CANARY).await;
        assert_eq!(count_rows(&db, "canary").await, 1);
        db.close().await.expect("close");
    }

    // The file must not carry the plaintext SQLite header...
    assert!(
        !is_plaintext_sqlite_file(&db_path),
        "fresh DB must not start with 'SQLite format 3'"
    );
    // ...and neither the content nor the key may be readable on disk.
    assert!(
        scan_dir_for(dir.path(), CANARY.as_bytes()).is_none(),
        "plaintext canary leaked to disk"
    );
    assert!(
        scan_dir_for(dir.path(), KEY_A.as_bytes()).is_none(),
        "key material leaked to disk"
    );
    assert!(
        !dir.path().join(".db-key").exists(),
        "env-provisioned key must not be written to a keyfile"
    );

    // Reopen with the same key: content survives.
    let db = connect_sqlite_with_app_pragmas(&path_str, false)
        .await
        .expect("reopen with key");
    assert_eq!(count_rows(&db, "canary").await, 1);
    db.close().await.expect("close");
}

#[tokio::test]
async fn wrong_key_fails_closed_with_recovery_hint() {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();

    {
        let (_env, _lock) = lock_env(dir.path(), KEY_A);
        let db = connect_sqlite_with_app_pragmas(&path_str, true)
            .await
            .expect("create with KEY_A");
        seed_canary(&db, CANARY).await;
        db.close().await.expect("close");
    }

    {
        let (_env, _lock) = lock_env(dir.path(), KEY_B);
        let err = connect_sqlite_with_app_pragmas(&path_str, false)
            .await
            .expect_err("wrong key must fail closed");
        match err {
            DatabaseError::ConnectionFailed(msg) => {
                assert!(msg.contains("does not match"), "missing hint: {msg}");
                assert!(msg.contains("LIBRAGENT_DB_KEY"), "missing hint: {msg}");
                assert!(msg.contains("fails closed"), "missing hint: {msg}");
            }
            other => panic!("expected ConnectionFailed, got {other:?}"),
        }
    }

    // The file is untouched: KEY_A still opens it.
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db = connect_sqlite_with_app_pragmas(&path_str, false)
        .await
        .expect("KEY_A still opens the database");
    assert_eq!(count_rows(&db, "canary").await, 1);
    db.close().await.expect("close");
}

#[tokio::test]
async fn legacy_plaintext_migrates_with_parity_and_no_leftovers() {
    let dir = TempDir::new().expect("temp dir");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();
    write_plaintext_legacy(&db_path, true);

    let db = connect_sqlite_with_app_pragmas(&path_str, true)
        .await
        .expect("migration connect");

    // Encrypted in place, rows intact and readable through SQL.
    assert!(!is_plaintext_sqlite_file(&db_path));
    assert_eq!(count_rows(&db, "canary").await, 3);
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT body FROM canary ORDER BY id LIMIT 1".to_string(),
        ))
        .await
        .expect("select body")
        .expect("body row");
    let body: String = row.try_get("", "body").expect("body is text");
    assert_eq!(body, "alpha");

    // The vec0 virtual table survived the export (module is registered
    // process-wide before migration connections open).
    let virtual_tables: i64 = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) AS n FROM sqlite_master WHERE sql LIKE 'CREATE VIRTUAL TABLE%' AND name = 'vec_items'"
                .to_string(),
        ))
        .await
        .expect("virtual table query")
        .expect("virtual table row")
        .try_get::<i64>("", "n")
        .expect("count is i64");
    assert_eq!(
        virtual_tables, 1,
        "vec0 virtual table must survive migration"
    );

    // No plaintext content or key on disk, and no migration leftovers.
    assert!(
        scan_dir_for(dir.path(), CANARY.as_bytes()).is_none(),
        "plaintext canary leaked to disk after migration"
    );
    assert!(
        !migration_tmp_path(&db_path).exists(),
        "migration temp file must be removed"
    );

    db.close().await.expect("close");

    // A second connect is a no-op migration path (already encrypted).
    let db = connect_sqlite_with_app_pragmas(&path_str, false)
        .await
        .expect("reopen migrated");
    assert_eq!(count_rows(&db, "canary").await, 3);
    db.close().await.expect("close");
}

#[tokio::test]
async fn migration_failure_preserves_plaintext_original() {
    let dir = TempDir::new().expect("temp dir");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();
    write_plaintext_legacy(&db_path, false);

    // Block the temp copy: a directory at the temp path makes the stale-file
    // cleanup fail deterministically (also as root, where chmod would not).
    let tmp = migration_tmp_path(&db_path);
    std::fs::create_dir(&tmp).expect("create blocking dir at temp path");

    let err = connect_sqlite_with_app_pragmas(&path_str, true)
        .await
        .expect_err("migration must fail while the temp path is blocked");
    match err {
        DatabaseError::ConnectionFailed(msg) => {
            assert!(msg.contains("stale migration temp file"), "got: {msg}");
        }
        other => panic!("expected ConnectionFailed, got {other:?}"),
    }

    // The original is untouched: still plaintext, rows intact.
    assert!(is_plaintext_sqlite_file(&db_path));
    assert_eq!(sqlite_count(&db_path), 3);
    assert!(scan_dir_for(dir.path(), CANARY.as_bytes()).is_some());

    std::fs::remove_dir_all(&tmp).expect("cleanup blocking dir");
}

#[tokio::test]
async fn vacuum_into_copy_stays_encrypted() {
    let dir = TempDir::new().expect("temp dir");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();

    {
        let db = connect_sqlite_with_app_pragmas(&path_str, true)
            .await
            .expect("create");
        seed_canary(&db, CANARY).await;
        db.execute(Statement::from_string(
            DatabaseBackend::Sqlite,
            "INSERT INTO canary(body) VALUES ('second')".to_string(),
        ))
        .await
        .expect("second row");
        db.close().await.expect("close");
    }

    // VACUUM INTO is how backups and the headless write-back snapshot the DB;
    // from a keyed connection the copy must stay encrypted (spike #3784).
    let copy = dir.path().join("copy.backup.db");
    let copy_sql = copy.to_string_lossy().replace('\'', "''");
    let db = connect_sqlite_with_app_pragmas(&path_str, false)
        .await
        .expect("reopen");
    db.execute(Statement::from_string(
        DatabaseBackend::Sqlite,
        format!("VACUUM INTO '{copy_sql}'"),
    ))
    .await
    .expect("VACUUM INTO");
    db.close().await.expect("close");

    assert!(
        !is_plaintext_sqlite_file(&copy),
        "VACUUM INTO output must stay encrypted"
    );
    let bytes = std::fs::read(&copy).expect("read copy");
    assert!(
        !bytes.windows(CANARY.len()).any(|w| w == CANARY.as_bytes()),
        "plaintext canary leaked into the backup copy"
    );

    // The copy opens with the same key and holds the same rows.
    let conn = rusqlite::Connection::open(&copy).expect("open copy");
    apply_key_pragma_if_encrypted(&conn, &copy).expect("key applies to the copy");
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM canary", [], |row| row.get(0))
        .expect("count copy");
    assert_eq!(n, 2);
    drop(conn);
}

#[tokio::test]
async fn init_database_migrates_legacy_profile_and_encrypts_backups() {
    let dir = TempDir::new().expect("temp dir");
    let (_env, _lock) = lock_env(dir.path(), KEY_A);
    let db_path = dir.path().join("libragent_v2.db");
    let path_str = db_path.to_string_lossy().to_string();
    write_plaintext_legacy(&db_path, false);
    let url = format_sqlite_url(&path_str);

    {
        // The real startup path: migrate, then run SeaORM migrations.
        let db = init_database(&url)
            .await
            .expect("init_database on legacy DB");
        assert!(!is_plaintext_sqlite_file(&db_path));
        assert_eq!(count_rows(&db, "canary").await, 3);
        // The app schema exists after migrations.
        assert!(count_rows(&db, "sessions").await >= 0);
        db.close().await.expect("close");
    }

    // First run had pending migrations, so an encrypted backup exists.
    let backups = dir.path().join("backups");
    let mut encrypted_backups = 0;
    for entry in std::fs::read_dir(&backups).expect("backups dir created on first migration run") {
        let path = entry.expect("backup entry").path();
        if path.to_string_lossy().contains(".backup.") {
            assert!(
                !is_plaintext_sqlite_file(&path),
                "backup {} must stay encrypted",
                path.display()
            );
            encrypted_backups += 1;
        }
    }
    assert!(
        encrypted_backups >= 1,
        "expected an encrypted first-run backup"
    );

    // Second startup: idempotent (no re-migration, no new backups needed).
    let db = init_database(&url).await.expect("second init_database");
    assert_eq!(count_rows(&db, "canary").await, 3);
    db.close().await.expect("close");

    // No plaintext content or key material anywhere under the data dir.
    assert!(
        scan_dir_for(dir.path(), CANARY.as_bytes()).is_none(),
        "plaintext canary leaked to disk"
    );
    assert!(
        scan_dir_for(dir.path(), KEY_A.as_bytes()).is_none(),
        "key material leaked to disk"
    );
}
