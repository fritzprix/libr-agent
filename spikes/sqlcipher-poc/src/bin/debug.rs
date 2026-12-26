//! #3784 debug: isolate the "file is not a database" failure — rusqlite
//! keyed flow vs sqlx keyed pool, on fresh and pre-existing files.
use std::str::FromStr;

use rusqlite::Connection;
use sqlx::Row;

fn header_plaintext(p: &std::path::Path) -> bool {
    std::fs::read(p)
        .map(|b| b.starts_with(b"SQLite format 3\0"))
        .unwrap_or(false)
}

fn main() {
    let base = std::env::args().nth(1).expect("usage: debug <tmpdir>");
    std::fs::create_dir_all(&base).unwrap();

    // A: fresh file, rusqlite, key first.
    let pa = std::path::Path::new(&base).join("a.db");
    let _ = std::fs::remove_file(&pa);
    let c = Connection::open(&pa).unwrap();
    c.pragma_update(None, "key", "poc-secret-key-3784").unwrap();
    c.execute_batch("PRAGMA journal_mode = WAL; CREATE TABLE t(v TEXT); INSERT INTO t VALUES ('a');")
        .unwrap();
    let n: i64 = c.query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).unwrap();
    println!("A rusqlite fresh keyed: rows={n} plaintext_header={}", header_plaintext(&pa));
    drop(c);

    // B: the SAME file from A, sqlx pool with quoted key pragma.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{}", pa.display()))
            .unwrap()
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .pragma("key", "'poc-secret-key-3784'");
        match sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(2)
            .connect_with(opts)
            .await
        {
            Ok(pool) => {
                let n: i64 = sqlx::query("SELECT COUNT(*) FROM t")
                    .fetch_one(&pool)
                    .await
                    .map(|r| r.get(0))
                    .unwrap_or(-1);
                println!("B sqlx on rusqlite-keyed file: rows={n}");
            }
            Err(e) => println!("B sqlx on rusqlite-keyed file: ERR {e}"),
        }
    });

    scenario_d(&base);
    scenario_e(&base);
    scenario_g(&base);
    // C: fresh file, sqlx pool creates it keyed (no prior rusqlite touch).
    let pc = std::path::Path::new(&base).join("c.db");
    let _ = std::fs::remove_file(&pc);
    rt.block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{}", pc.display()))
            .unwrap()
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .pragma("key", "'poc-secret-key-3784'");
        match sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(2)
            .connect_with(opts)
            .await
        {
            Ok(pool) => {
                sqlx::query("CREATE TABLE t(v TEXT)")
                    .execute(&pool)
                    .await
                    .unwrap();
                sqlx::query("INSERT INTO t VALUES ('x')")
                    .execute(&pool)
                    .await
                    .unwrap();
                println!(
                    "C sqlx fresh keyed create: ok plaintext_header={}",
                    header_plaintext(&pc)
                );
            }
            Err(e) => println!("C sqlx fresh keyed create: ERR {e}"),
        }
    });
}
// D: exact replica of the main PoC's check-2 pool options (busy_timeout,
// min 2 / max 4) on a fresh file.
#[allow(dead_code)]
fn scenario_d(base: &str) {
    let pd = std::path::Path::new(base).join("d.db");
    let _ = std::fs::remove_file(&pd);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{}", pd.display()))
            .unwrap()
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .pragma("key", "'poc-secret-key-3784'");
        match sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(2)
            .max_connections(4)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect_with(opts)
            .await
        {
            Ok(pool) => {
                sqlx::query("CREATE TABLE t(v TEXT)").execute(&pool).await.unwrap();
                println!("D exact check-2 options on fresh file: ok");
            }
            Err(e) => println!("D exact check-2 options on fresh file: ERR {e}"),
        }
    });
}

// E: replicate the main PoC's exact sequence — check 1 (plain rusqlite open
// + PRAGMA cipher_version, connection kept alive) then check 2 (keyed pool
// on a second fresh file).
#[allow(dead_code)]
fn scenario_e(base: &str) {
    let pe = std::path::Path::new(base).join("e1.db");
    let _ = std::fs::remove_file(&pe);
    let conn = Connection::open(&pe).unwrap();
    let cv: String = conn
        .query_row("PRAGMA cipher_version", [], |r| r.get(0))
        .unwrap_or_default();
    println!("E check-1 replica: cipher_version={cv:?} (conn kept alive)");

    let pe2 = std::path::Path::new(base).join("e2.db");
    let _ = std::fs::remove_file(&pe2);
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{}", pe2.display()))
            .unwrap()
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .busy_timeout(std::time::Duration::from_secs(5))
            .pragma("key", "'poc-secret-key-3784'");
        match sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(2)
            .max_connections(4)
            .acquire_timeout(std::time::Duration::from_secs(10))
            .connect_with(opts)
            .await
        {
            Ok(pool) => {
                sqlx::query("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)")
                    .execute(&pool)
                    .await
                    .unwrap();
                println!("E keyed pool after plain rusqlite conn: ok");
            }
            Err(e) => println!("E keyed pool after plain rusqlite conn: ERR {e}"),
        }
    });
}

// G: the failing main sequence — sqlx pool creates+writes an encrypted WAL
// file, close it, then reopen the SAME file with a second sqlx pool.
#[allow(dead_code)]
fn scenario_g(base: &str) {
    let pg = std::path::Path::new(base).join("g.db");
    let _ = std::fs::remove_file(&pg);
    let _ = std::fs::remove_file(format!("{}-wal", pg.display()));
    let _ = std::fs::remove_file(format!("{}-shm", pg.display()));
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let opts = || {
            sqlx::sqlite::SqliteConnectOptions::from_str(&format!("sqlite://{}", pg.display()))
                .unwrap()
                .create_if_missing(true)
                .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
                .busy_timeout(std::time::Duration::from_secs(5))
                .pragma("key", "'poc-secret-key-3784'")
        };
        let p1 = sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(2)
            .max_connections(4)
            .connect_with(opts())
            .await
            .expect("G create");
        sqlx::query("CREATE TABLE t(id INTEGER PRIMARY KEY, v TEXT)")
            .execute(&p1)
            .await
            .unwrap();
        sqlx::query("INSERT INTO t(v) VALUES ('a')")
            .execute(&p1)
            .await
            .unwrap();
        p1.close().await;
        println!(
            "G after close: db={} wal={} shm={}",
            pg.exists(),
            std::path::Path::new(&format!("{}-wal", pg.display())).exists(),
            std::path::Path::new(&format!("{}-shm", pg.display())).exists()
        );
        match sqlx::sqlite::SqlitePoolOptions::new()
            .min_connections(2)
            .max_connections(4)
            .connect_with(opts())
            .await
        {
            Ok(p2) => {
                let n: i64 = sqlx::query("SELECT COUNT(*) FROM t")
                    .fetch_one(&p2)
                    .await
                    .map(|r| r.get(0))
                    .unwrap_or(-1);
                println!("G reopen same sqlx-created file: rows={n}");
            }
            Err(e) => println!("G reopen same sqlx-created file: ERR {e}"),
        }
    });
}
