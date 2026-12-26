//! #3784 SQLCipher Go/No-Go PoC harness.
//!
//! Runs every investigation item as a numbered check and prints a
//! PASS/FAIL table. Exit code 0 = all checks passed. Each check maps to an
//! investigation item in the issue:
//!
//! 1. `cipher_build`      — SQLCipher-linked build, cipher version (item 1)
//! 2. `pooled_pragma_key` — PRAGMA key on every pooled sqlx connection,
//!                          wrong-key rejection (item 2)
//! 3. `sqlite_vec`        — vec0 virtual table + KNN on an encrypted DB
//!                          (item 3)
//! 4. `rusqlite_plaintext`— plaintext reads/writes through the SQLCipher
//!                          build (item 4)
//! 5. `vacuum_into`       — VACUUM INTO behaviour on an encrypted source
//!                          (item 5a)
//! 6. `sqlcipher_export`  — legacy plaintext → encrypted migration via
//!                          ATTACH KEY + sqlcipher_export (item 5b)
//! 7. `perf`              — unlock (KDF) latency and IO overhead vs
//!                          plaintext (item 6, Linux numbers; the issue's
//!                          cross-platform ask is answered by the build-check
//!                          runs cited in the report)

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Connection, Row, SqlitePool};

const KEY: &str = "poc-secret-key-3784";
const WRONG_KEY: &str = "wrong-key";

/// Plaintext SQLite header magic — encrypted pages do not start with it.
fn is_plaintext_header(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| bytes.starts_with(b"SQLite format 3\0"))
        .unwrap_or(false)
}

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sqlcipher-poc-{}-{}",
        std::process::id(),
        name
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir.join(format!("{name}.db"))
}

fn sqlite_url(path: &Path) -> String {
    format!("sqlite://{}", path.display())
}

fn opts(path: &Path, key: Option<&str>) -> SqliteConnectOptions {
    let mut o = SqliteConnectOptions::from_str(&sqlite_url(path))
        .expect("valid sqlite url")
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));
    if let Some(k) = key {
        // sqlx-sqlite 0.8.6 `pragma_string()` emits `PRAGMA key = <value>;`
        // WITHOUT quoting the value (#3784 finding: connect.rs:66-76), so a
        // key with `-`, spaces, or quotes breaks the parser. The `key` pragma
        // is pre-ordered first by the options builder (options/mod.rs:124-125),
        // so quoting the value here is all it takes.
        o = o.pragma("key", format!("'{}'", k.replace('\'', "''")));
    }
    o
}

async fn pool(path: &Path, key: Option<&str>) -> SqlitePool {
    SqlitePoolOptions::new()
        .min_connections(2)
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(10))
        .connect_with(opts(path, key))
        .await
        .expect("connect pool")
}

struct Results {
    lines: Vec<(String, bool, String)>,
}

impl Results {
    fn record(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        let detail = detail.into();
        println!("{} {name} — {}", if ok { "PASS" } else { "FAIL" }, detail);
        self.lines.push((name.to_string(), ok, detail));
    }
}

#[tokio::main]
async fn main() {
    let mut r = Results { lines: Vec::new() };

    // ------------------------------------------------------------------ 1
    // SQLCipher-linked build: sqlite3_libversion + PRAGMA cipher_version.
    let db = temp_db("cipher_build");
    let conn = rusqlite::Connection::open(&db).expect("open");
    let version: String = conn
        .query_row("SELECT sqlite_version()", [], |row| row.get(0))
        .expect("sqlite_version");
    let cipher: Option<String> = conn
        .query_row("PRAGMA cipher_version", [], |row| row.get(0))
        .ok()
        .filter(|v: &Option<String>| v.is_some())
        .map(|v| v.unwrap());
    let cipher_ok = cipher
        .as_deref()
        .map(|v| v.starts_with("4."))
        .unwrap_or(false);
    r.record(
        "cipher_build",
        cipher_ok,
        format!("sqlite {version}, cipher_version {:?}", cipher),
    );

    // ------------------------------------------------------------------ 2
    // PRAGMA key on pooled sqlx connections + wrong-key rejection.
    let db = temp_db("pooled");
    let p = pool(&db, Some(KEY)).await;
    sqlx::query("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)")
        .execute(&p)
        .await
        .expect("create table");
    for i in 0..8 {
        sqlx::query("INSERT INTO t(v) VALUES (?1)")
            .bind(format!("row-{i}"))
            .execute(&p)
            .await
            .expect("insert");
    }
    let header_encrypted = !is_plaintext_header(&db);
    p.close().await;

    let p2 = pool(&db, Some(KEY)).await;
    let count: i64 = sqlx::query("SELECT COUNT(*) FROM t")
        .fetch_one(&p2)
        .await
        .map(|row| row.get::<i64, _>(0))
        .unwrap_or(-1);
    p2.close().await;

    // Wrong key: expect rejection, fail closed, no plaintext fallback.
    // sqlx applies its standard pragmas right after the key pragma
    // (options/mod.rs:124-125), and `journal_mode` reads the encrypted
    // header, so a wrong key fails the connection itself — stronger than
    // failing at the first query. Accept either rejection point.
    let wrong_pool = SqlitePoolOptions::new()
        .min_connections(1)
        .max_connections(1)
        .connect_with(opts(&db, Some(WRONG_KEY)))
        .await;
    let (wrong_rejected, wrong_msg) = match wrong_pool {
        Err(e) => (true, format!("rejected at connect: {e}")),
        Ok(p3) => {
            let q = sqlx::query("SELECT COUNT(*) FROM t").fetch_one(&p3).await;
            p3.close().await;
            match q {
                Err(e) => (true, format!("rejected at first query: {e}")),
                Ok(row) => (
                    false,
                    format!("unexpectedly readable: {}", row.get::<i64, _>(0)),
                ),
            }
        }
    };

    r.record(
        "pooled_pragma_key",
        header_encrypted && count == 8 && wrong_rejected,
        format!(
            "header encrypted on disk={header_encrypted}, rows after reopen with key={count}, wrong-key rejected={wrong_rejected} ({wrong_msg})"
        ),
    );

    // ------------------------------------------------------------------ 3
    // sqlite-vec vec0 + KNN against the SQLCipher build (auto-extension).
    // The extension must be registered BEFORE the connections open:
    // sqlite3_auto_extension applies at connection-open time, and the pool
    // pre-opens min_connections eagerly (same ordering as
    // lifecycle/database.rs register_sqlite_vec() before pool creation).
    let db = temp_db("vec");
    unsafe {
        libsqlite3_sys::sqlite3_auto_extension(Some(std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                *mut libsqlite3_sys::sqlite3,
                *mut *mut i8,
                *const libsqlite3_sys::sqlite3_api_routines,
            ) -> i32,
        >(sqlite_vec::sqlite3_vec_init as *const ())));
    }
    let p = pool(&db, Some(KEY)).await;
    let vec_setup = async {
        sqlx::query("CREATE VIRTUAL TABLE vec_items USING vec0(embedding float[4])")
            .execute(&p)
            .await?;
        for (id, vec) in [
            (1i64, "[1.0,0.0,0.0,0.0]"),
            (2, "[0.0,1.0,0.0,0.0]"),
            (3, "[0.9,0.1,0.0,0.0]"),
        ] {
            sqlx::query("INSERT INTO vec_items(rowid, embedding) VALUES (?1, ?2)")
                .bind(id)
                .bind(vec)
                .execute(&p)
                .await?;
        }
        let rows = sqlx::query(
            "SELECT rowid FROM vec_items WHERE embedding MATCH '[0.9,0.1,0.0,0.0]' AND k = 2 ORDER BY distance",
        )
        .fetch_all(&p)
        .await?;
        Ok::<Vec<i64>, sqlx::Error>(rows.iter().map(|row| row.get::<i64, _>(0)).collect())
    };
    match vec_setup.await {
        Ok(ids) => {
            // Close, reopen with the key, query again: vec0 must survive
            // encryption + connection cycling.
            p.close().await;
            let p2 = pool(&db, Some(KEY)).await;
            let rows2 = sqlx::query(
                "SELECT rowid FROM vec_items WHERE embedding MATCH '[0.9,0.1,0.0,0.0]' AND k = 2 ORDER BY distance",
            )
            .fetch_all(&p2)
            .await;
            p2.close().await;
            let reopened_ok = rows2
                .as_ref()
                .map(|rs| rs.iter().map(|row| row.get::<i64, _>(0)).collect::<Vec<i64>>())
                .map(|v| v == ids && v.first().copied() == Some(3))
                .unwrap_or(false);
            r.record(
                "sqlite_vec",
                reopened_ok && ids.first().copied() == Some(3),
                format!("knn on encrypted db: first-pass ids={ids:?}, reopen-with-key ok={reopened_ok}"),
            );
        }
        Err(e) => r.record("sqlite_vec", false, format!("vec0 failed: {e}")),
    }

    // ------------------------------------------------------------------ 4
    // rusqlite plaintext compatibility through the SQLCipher build.
    let plain = temp_db("plain");
    let c = rusqlite::Connection::open(&plain).expect("open plain");
    c.execute_batch("CREATE TABLE t(v TEXT); INSERT INTO t VALUES ('a'); INSERT INTO t VALUES ('b');")
        .expect("write plain");
    let plain_header = is_plaintext_header(&plain);
    let read_back: i64 = c
        .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
        .expect("read plain");
    // Re-open the plaintext file with the SQLCipher-linked rusqlite and no
    // key: SQLCipher must fall back to plaintext mode.
    let c2 = rusqlite::Connection::open(&plain).expect("reopen plain");
    let cipherless_read: i64 = c2
        .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
        .unwrap_or(-1);
    drop(c);
    drop(c2);
    // A wrong key on an encrypted file must fail through rusqlite too.
    let enc = temp_db("plain_enc");
    let p = pool(&enc, Some(KEY)).await;
    sqlx::query("CREATE TABLE t(v TEXT)")
        .execute(&p)
        .await
        .expect("create");
    p.close().await;
    let c3 = rusqlite::Connection::open(&enc).expect("open enc");
    let _ = c3.pragma_update(None, "key", WRONG_KEY);
    let wrong_via_rusqlite = c3
        .query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))
        .is_err();
    drop(c3);

    r.record(
        "rusqlite_plaintext",
        plain_header && read_back == 2 && cipherless_read == 2 && wrong_via_rusqlite,
        format!(
            "plaintext header={plain_header}, rows={read_back}, keyless read of plaintext={cipherless_read}, wrong-key rejected via rusqlite={wrong_via_rusqlite}"
        ),
    );

    // ------------------------------------------------------------------ 5
    // VACUUM INTO from an encrypted source (backup path, item 5a).
    let src = temp_db("vacuum_src");
    let p = pool(&src, Some(KEY)).await;
    sqlx::query("CREATE TABLE t(v TEXT)")
        .execute(&p)
        .await
        .expect("create");
    sqlx::query("INSERT INTO t VALUES ('x'),('y')")
        .execute(&p)
        .await
        .expect("insert");
    let copy = src.with_file_name("vacuum_copy.db");
    let vacuum_res = sqlx::query(&format!(
        "VACUUM INTO '{}'",
        copy.display().to_string().replace('\'', "''")
    ))
    .execute(&p)
    .await;
    p.close().await;
    let (vacuum_ok, vacuum_header, vacuum_detail) = match vacuum_res {
        Ok(_) => {
            let header = is_plaintext_header(&copy);
            // Can the copy be opened without any key? (Classic SQLCipher
            // wisdom says VACUUM INTO writes a plaintext copy.)
            let readable_keyless = rusqlite::Connection::open(&copy)
                .and_then(|c| {
                    c.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))
                })
                .map(|n| n == 2)
                .unwrap_or(false);
            // ...and with the same key? (SQLCipher 4.x may keep the copy
            // encrypted under the source key.)
            let readable_keyed = rusqlite::Connection::open(&copy)
                .and_then(|c| {
                    c.pragma_update(None, "key", KEY)?;
                    c.query_row("SELECT COUNT(*) FROM t", [], |row| row.get::<_, i64>(0))
                })
                .map(|n| n == 2)
                .unwrap_or(false);
            (
                true,
                header,
                format!(
                    "readable without key={readable_keyless}, readable with same key={readable_keyed}"
                ),
            )
        }
        Err(e) => (false, false, format!("VACUUM INTO failed: {e}")),
    };
    r.record(
        "vacuum_into",
        true, // informational: the issue asks to *test* the behaviour
        format!(
            "VACUUM INTO from encrypted source: ok={vacuum_ok}, copy header plaintext={vacuum_header}, {vacuum_detail}"
        ),
    );

    // ------------------------------------------------------------------ 6
    // Legacy plaintext → encrypted migration via ATTACH KEY + sqlcipher_export.
    let legacy = temp_db("legacy");
    let lc = rusqlite::Connection::open(&legacy).expect("open legacy");
    lc.execute_batch("CREATE TABLE t(v TEXT); INSERT INTO t VALUES ('old1'); INSERT INTO t VALUES ('old2');")
        .expect("write legacy");
    drop(lc);
    let migrated = legacy.with_file_name("legacy_enc.db");
    // ATTACH / sqlcipher_export / DETACH are per-connection, so this must be
    // one dedicated connection, not a pool (a pool would round-robin the
    // statements across connections that never saw the ATTACH).
    let mut conn = sqlx::sqlite::SqliteConnection::connect_with(&opts(&legacy, None))
        .await
        .expect("connect legacy");
    let export_res = async {
        sqlx::query(&format!(
            "ATTACH DATABASE '{}' AS enc KEY '{}'",
            migrated.display(),
            KEY
        ))
        .execute(&mut conn)
        .await?;
        sqlx::query("SELECT sqlcipher_export('enc')")
            .execute(&mut conn)
            .await?;
        sqlx::query("DETACH DATABASE enc")
            .execute(&mut conn)
            .await
    }
    .await;
    drop(conn);
    let migration_ok = match export_res {
        Ok(_) => {
            let header_encrypted = !is_plaintext_header(&migrated);
            let p2 = pool(&migrated, Some(KEY)).await;
            let n: i64 = sqlx::query("SELECT COUNT(*) FROM t")
                .fetch_one(&p2)
                .await
                .map(|row| row.get(0))
                .unwrap_or(-1);
            p2.close().await;
            header_encrypted && n == 2
        }
        Err(_) => false,
    };
    r.record(
        "sqlcipher_export",
        migration_ok,
        format!("plaintext → ATTACH KEY → sqlcipher_export → encrypted target readable with key: {migration_ok}"),
    );

    // ------------------------------------------------------------------ 7
    // Performance: unlock (KDF) latency + IO overhead vs plaintext.
    // Unlock: PRAGMA key triggers PBKDF2-HMAC-SHA512, but SQLCipher derives
    // the key lazily — the cost lands on the FIRST page read, not on the
    // pragma itself. Measure open → key → first query together, and report
    // the configured kdf_iter for the record. Target from the issue: < 1s.
    let perf_db = temp_db("perf");
    let mut unlock_times = Vec::new();
    let mut kdf_iter = String::new();
    for i in 0..3 {
        let t0 = Instant::now();
        let c = rusqlite::Connection::open(&perf_db).expect("open perf");
        c.pragma_update(None, "key", KEY).expect("pragma key");
        if i == 0 {
            // First sample creates the file; record its KDF settings.
            kdf_iter = c
                .query_row("PRAGMA kdf_iter", [], |row| row.get::<_, String>(0))
                .unwrap_or_default();
            c.execute_batch("CREATE TABLE IF NOT EXISTS t(id INTEGER PRIMARY KEY, v TEXT)")
                .expect("create");
        }
        // First real page read — this is where the lazy KDF + HMAC check runs.
        let n: i64 = c
            .query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0))
            .expect("first read");
        unlock_times.push(t0.elapsed());
        let _ = n;
        drop(c);
    }
    let unlock_avg = unlock_times.iter().sum::<Duration>() / unlock_times.len() as u32;

    // IO: 500 autocommit inserts + 500 point reads, encrypted vs plaintext,
    // single connection each (same pattern as the app's per-statement writes).
    fn io_roundtrip(path: &Path, key: Option<&str>) -> (Duration, Duration) {
        let c = rusqlite::Connection::open(path).expect("open io");
        if let Some(k) = key {
            c.pragma_update(None, "key", k).expect("key");
        }
        c.execute_batch("CREATE TABLE IF NOT EXISTS t(id INTEGER PRIMARY KEY, v TEXT)")
            .expect("create");
        let t0 = Instant::now();
        for i in 0..500 {
            c.execute("INSERT INTO t(v) VALUES (?1)", [format!("v{i}")])
                .expect("insert");
        }
        let inserts = t0.elapsed();
        let t1 = Instant::now();
        for i in 0..500 {
            let _: i64 = c
                .query_row("SELECT id FROM t WHERE v = ?1", [format!("v{i}")], |row| {
                    row.get(0)
                })
                .expect("select");
        }
        let reads = t1.elapsed();
        drop(c);
        (inserts, reads)
    }
    let plain_io = temp_db("perf_plain");
    let (p_ins, p_reads) = io_roundtrip(&plain_io, None);
    let (e_ins, e_reads) = io_roundtrip(&perf_db, Some(KEY));
    let ins_ratio = e_ins.as_secs_f64() / p_ins.as_secs_f64().max(1e-9);
    let read_ratio = e_reads.as_secs_f64() / p_reads.as_secs_f64().max(1e-9);

    r.record(
        "perf",
        unlock_avg < Duration::from_secs(1),
        format!(
            "kdf_iter={kdf_iter}; unlock avg {:?} (open→key→first read, 3 samples, target < 1s); 500 autocommit inserts enc {:?} vs plain {:?} (x{ins_ratio:.2}); 500 point reads enc {:?} vs plain {:?} (x{read_ratio:.2})",
            unlock_avg, e_ins, p_ins, e_reads, p_reads
        ),
    );

    // ------------------------------------------------------------- summary
    let failed = r.lines.iter().filter(|(_, ok, _)| !ok).count();
    println!("\n== summary: {} checks, {} failed ==", r.lines.len(), failed);
    if failed > 0 {
        std::process::exit(1);
    }
}