//! SQLCipher encryption at rest for the LibrAgent SQLite database (#3789).
//!
//! The app's SQLite files are encrypted with SQLCipher 4, linked through
//! `libsqlite3-sys/bundled-sqlcipher-vendored-openssl` (see `Cargo.toml`; the
//! same static build serves sqlx, rusqlite and sqlite-vec — spike #3784
//! `spikes/sqlcipher-poc/REPORT.md`). Every file-database connection receives
//! a `PRAGMA key` before any other work, and sqlx pre-orders the `key` pragma,
//! so pooled connections opened later in the process lifetime are encrypted
//! too.
//!
//! # Key management (spike Option A)
//!
//! A random 256-bit key, hex-encoded (64 characters — hex is safe inside the
//! generated `PRAGMA key` statement), resolved in this order:
//!
//! 1. `LIBRAGENT_DB_KEY` environment variable — the documented supply path for
//!    non-GUI runs (`libragent-cli`, `libragent-tui`, E2E, bench, CI) and for
//!    key recovery/rotation.
//! 2. OS keychain: service `com.libr-agent.db`, account = profile name
//!    (`prod` / `dev` / `demo`). Generated and stored on first use.
//! 3. Keyfile fallback `<data_dir>/.db-key` (mode 0600) when no keychain
//!    storage exists (headless Linux without Secret Service, containers).
//!
//! Key material is zeroized in memory when the [`DbKey`] guard is dropped and
//! is never logged. A wrong key fails closed: SQLCipher reports
//! "file is not a database", which [`map_connect_error`] turns into an
//! explicit recovery hint — there is no plaintext fallback.
//!
//! # Legacy migration
//!
//! [`migrate_legacy_plaintext_to_encrypted`] converts a pre-encryption
//! plaintext database in place: one dedicated connection exports schema and
//! data into a sibling temp file via `ATTACH ... KEY` + `sqlcipher_export`,
//! the copy is verified (`PRAGMA integrity_check`, per-table row counts,
//! virtual-table parity), stale WAL sidecars are removed, and the encrypted
//! copy is atomically renamed over the original. Any failure leaves the
//! plaintext original untouched for a clean retry.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use keyring::Entry;
use log::{info, warn};
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sea_orm::sqlx::{self, Connection};
use zeroize::Zeroizing;

use super::database_error::{DatabaseError, DatabaseResult};

/// OS keychain service holding the database encryption key (#3789).
const KEY_SERVICE: &str = "com.libr-agent.db";

/// Environment variable that overrides keychain/keyfile key supply.
/// Documented supply path for CLI, TUI, E2E, bench and CI runs.
const KEY_ENV: &str = "LIBRAGENT_DB_KEY";

/// Keyfile name inside the profile data dir, used when no OS keychain
/// storage exists (headless hosts, containers).
const KEYFILE_NAME: &str = ".db-key";

/// Suffix of the temporary encrypted copy used during legacy migration.
const MIGRATION_TMP_SUFFIX: &str = ".sqlcipher-mig.tmp";

/// First 16 bytes of an unencrypted SQLite database file.
const PLAINTEXT_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// A resolved SQLCipher key: 64 lowercase-hex characters (256 bits).
///
/// Zeroized on drop. `Debug` deliberately hides the key material.
pub struct DbKey(Zeroizing<String>);

impl DbKey {
    fn from_hex(hex: String) -> Self {
        DbKey(Zeroizing::new(hex))
    }

    /// The 64-character lowercase-hex key value.
    pub fn hex(&self) -> &str {
        &self.0
    }

    /// Pre-quoted SQL literal for `PRAGMA key = <value>` and
    /// `ATTACH DATABASE ... KEY <value>`.
    ///
    /// sqlx interpolates pragma values into statement text without quoting
    /// them (spike #3784), so the value must carry its own quotes.
    pub fn pragma_value(&self) -> String {
        format!("'{}'", self.0.replace('\'', "''"))
    }
}

impl Clone for DbKey {
    fn clone(&self) -> Self {
        DbKey(Zeroizing::new(self.0.to_string()))
    }
}

impl std::fmt::Debug for DbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never expose the key material through Debug/log formatting.
        f.debug_tuple("DbKey")
            .field(&format_args!("<{}-char hex key>", self.0.len()))
            .finish()
    }
}

/// Generate a random 256-bit key, hex-encoded (64 lowercase characters).
fn generate_key_hex() -> DatabaseResult<String> {
    // Zeroized on scope exit: the raw 32 key bytes must not linger on the
    // stack (gatekeeper G1.1); the hex copy is zeroized by its `DbKey` owner.
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *bytes).map_err(|e| {
        DatabaseError::ConnectionFailed(format!("Failed to generate a database key: {e}"))
    })?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Normalize a raw key candidate; `None` when it is not exactly 64 hex chars.
fn validate_key_hex(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.len() != 64 || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(raw.to_ascii_lowercase())
}

/// Resolve the SQLCipher key for file databases (see the module docs for the
/// resolution order: env → OS keychain → keyfile fallback).
///
/// Fails closed with an actionable [`DatabaseError::ConnectionFailed`] when a
/// supplied key is malformed; a malformed stored key is never silently
/// regenerated, because a fresh key cannot open databases encrypted with the
/// old one.
pub fn resolve_db_key() -> DatabaseResult<DbKey> {
    if let Ok(raw) = std::env::var(KEY_ENV) {
        if !raw.trim().is_empty() {
            return validate_key_hex(&raw).map(DbKey::from_hex).ok_or_else(|| {
                DatabaseError::ConnectionFailed(format!(
                    "{KEY_ENV} must be exactly 64 hexadecimal characters (a 256-bit key); \
                     got {} character(s)",
                    raw.trim().len()
                ))
            });
        }
    }
    resolve_db_key_keychain_or_keyfile()
}

fn resolve_db_key_keychain_or_keyfile() -> DatabaseResult<DbKey> {
    // An isolated data dir (nested dev instances, E2E/bench and CI UI
    // snapshots override `LIBRAGENT_DATA_DIR`) must not touch the host OS
    // keychain: it would read or overwrite the real profile entry and can
    // prompt interactively in unattended runs, so those use the isolated
    // keyfile only (gatekeeper G1.2).
    if std::env::var_os("LIBRAGENT_DATA_DIR").is_some_and(|dir| !dir.is_empty()) {
        return resolve_db_key_keyfile();
    }

    let account = crate::profile::resolve_profile().as_str();
    if let Ok(entry) = Entry::new(KEY_SERVICE, account) {
        match entry.get_password() {
            Ok(saved) => {
                return validate_key_hex(&saved)
                    .map(DbKey::from_hex)
                    .ok_or_else(|| {
                        DatabaseError::ConnectionFailed(format!(
                            "OS keychain entry {KEY_SERVICE}/{account} is not a valid \
                             64-character hex key. Delete that entry (or set {KEY_ENV}) and \
                             restart to generate a fresh key — a fresh key cannot open \
                             databases encrypted with the previous one."
                        ))
                    });
            }
            Err(keyring::Error::NoEntry) => {
                let hex = generate_key_hex()?;
                match entry.set_password(&hex) {
                    Ok(()) => {
                        info!(
                            "Generated a new SQLCipher database key in the OS keychain \
                             ({KEY_SERVICE}/{account})"
                        );
                        return Ok(DbKey::from_hex(hex));
                    }
                    Err(set_err) => {
                        warn!(
                            "Could not store the database key in the OS keychain \
                             ({set_err}); falling back to the keyfile"
                        );
                    }
                }
            }
            Err(storage_err) => {
                warn!(
                    "OS keychain unavailable ({storage_err}); falling back to the \
                     keyfile at {}",
                    keyfile_path().display()
                );
            }
        }
    } else {
        warn!(
            "Could not open OS keychain entry {KEY_SERVICE}/{account}; falling back \
             to the keyfile at {}",
            keyfile_path().display()
        );
    }
    resolve_db_key_keyfile()
}

fn keyfile_path() -> PathBuf {
    crate::profile::data_dir(crate::profile::resolve_profile()).join(KEYFILE_NAME)
}

/// Read and validate `<data_dir>/.db-key` when it exists; `None` while the
/// keyfile has not been created yet.
fn read_valid_keyfile(path: &Path) -> DatabaseResult<Option<DbKey>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(path).map_err(|e| {
        DatabaseError::ConnectionFailed(format!(
            "Failed to read the database keyfile {}: {e}",
            path.display()
        ))
    })?;
    validate_key_hex(&raw)
        .map(DbKey::from_hex)
        .ok_or_else(|| {
            DatabaseError::ConnectionFailed(format!(
                "Database keyfile {} is not a valid 64-character hex key; fix or delete \
                 it (and optionally set {KEY_ENV}), then restart",
                path.display()
            ))
        })
        .map(Some)
}

/// Keyfile fallback for hosts without keychain storage (headless CI,
/// containers), and the only source under an isolated `LIBRAGENT_DATA_DIR`.
/// The key lives at `<data_dir>/.db-key` with the same owner-only guarantees
/// as the rest of the data dir (#3785 helpers: hardened directory and a
/// Windows protected current-user DACL on the file); set [`KEY_ENV`] to
/// control key supply explicitly instead.
fn resolve_db_key_keyfile() -> DatabaseResult<DbKey> {
    let path = keyfile_path();
    if let Some(key) = read_valid_keyfile(&path)? {
        return Ok(key);
    }

    // A not-yet-existing data dir must not fail with ENOENT, and the
    // directory needs the same owner-only hardening as the file
    // (gatekeeper G1.1).
    if let Some(parent) = path.parent() {
        crate::utils::permissions::ensure_private_dir(parent).map_err(|e| {
            DatabaseError::ConnectionFailed(format!(
                "Failed to prepare the database key directory for {}: {e}",
                path.display()
            ))
        })?;
    }

    let hex = generate_key_hex()?;
    match crate::utils::permissions::write_private_file(&path, hex.as_bytes()) {
        Ok(()) => {
            info!(
                "Stored the SQLCipher database key in {} (keyfile fallback; set {KEY_ENV} to \
                 control key supply explicitly)",
                path.display()
            );
            Ok(DbKey::from_hex(hex))
        }
        Err(create_err) => {
            // `write_private_file` creates exclusively: another process may
            // have won a concurrent first-start race. Re-read the winner's
            // key instead of failing (gatekeeper G1.1).
            if let Some(key) = read_valid_keyfile(&path)? {
                info!(
                    "Using the database keyfile {} written by a concurrent process",
                    path.display()
                );
                return Ok(key);
            }
            Err(DatabaseError::ConnectionFailed(format!(
                "Failed to create the database keyfile {}: {create_err}",
                path.display()
            )))
        }
    }
}

/// True when `path` exists and starts with the plaintext SQLite magic header.
///
/// A missing file, a shorter-than-16-byte file, or an encrypted header all
/// return `false`.
pub fn is_plaintext_sqlite_file(path: &Path) -> bool {
    let mut magic = [0u8; 16];
    match std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)) {
        Ok(()) => &magic == PLAINTEXT_MAGIC,
        Err(_) => false,
    }
}

/// Map a connection error to a fail-closed [`DatabaseError`] with an explicit
/// wrong-key recovery hint (#3789 acceptance: clear message, no plaintext
/// fallback).
pub fn map_connect_error(path: &str, err: impl std::fmt::Display) -> DatabaseError {
    let msg = err.to_string();
    if msg.contains("not a database") {
        DatabaseError::ConnectionFailed(format!(
            "The database key does not match {path}: this file is encrypted with a \
             different key and SQLCipher fails closed (no plaintext fallback). Restore \
             the OS keychain entry (service {KEY_SERVICE}, account = your profile) or \
             set {KEY_ENV} to the key that encrypted this database."
        ))
    } else {
        DatabaseError::ConnectionFailed(msg)
    }
}

/// Apply the SQLCipher key to an already-opened `rusqlite` connection when the
/// file is (or will become) encrypted.
///
/// For headless tools that open the profile database directly instead of going
/// through [`super::database::connect_sqlite_database`]. Plaintext files (a
/// legacy database mid-migration, or a foreign SQLite file such as Firefox's
/// `cookies.sqlite`) are left keyless — SQLCipher reads them transparently.
///
/// The key pragma is lazy, so a cheap catalog read forces the first page
/// access and surfaces a wrong key here, with context, instead of on an
/// unrelated later query.
pub fn apply_key_pragma_if_encrypted(
    conn: &rusqlite::Connection,
    path: &Path,
) -> Result<(), String> {
    if is_plaintext_sqlite_file(path) {
        return Ok(());
    }
    let key = resolve_db_key().map_err(|e| e.to_string())?;
    conn.execute_batch(&format!("PRAGMA key = {};", key.pragma_value()))
        .map_err(|e| {
            format!(
                "Failed to apply the database key to {}: {e}",
                path.display()
            )
        })?;
    // query_row (not execute): the probe returns a result row, and rusqlite's
    // execute() rejects statements that return results.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))
        .map_err(|e| {
            format!(
                "The database key does not match {}: {e} — the file is encrypted with a \
                 different key (set {KEY_ENV} or restore the OS keychain entry \
                 {KEY_SERVICE})",
                path.display()
            )
        })?;
    Ok(())
}

fn sidecar_path(db: &Path, suffix: &str) -> PathBuf {
    let mut value = db.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn migration_tmp_path(db: &Path) -> PathBuf {
    sidecar_path(db, MIGRATION_TMP_SUFFIX)
}

fn escape_sql_string(raw: &str) -> String {
    raw.replace('\'', "''")
}

/// Migrate a legacy plaintext database to SQLCipher encryption, in place.
///
/// No-op (`Ok(false)`) when the file is missing, already encrypted, or too
/// small to identify. On success the encrypted copy has atomically replaced
/// the original and the plaintext content is gone from that path. On any
/// failure the original is untouched and a temp copy is cleaned up, so the
/// next start retries cleanly.
///
/// Concurrency note: two processes racing the same first startup would share
/// one temp path; if the losing rename fails because the winner already
/// swapped an encrypted file in, that counts as success.
pub async fn migrate_legacy_plaintext_to_encrypted(
    db_file_path: &str,
    key: &DbKey,
) -> DatabaseResult<bool> {
    let path = Path::new(db_file_path);
    if !is_plaintext_sqlite_file(path) {
        return Ok(false);
    }

    let tmp = migration_tmp_path(path);
    if tmp.exists() {
        // A crashed earlier run may have left a partial copy behind.
        std::fs::remove_file(&tmp).map_err(|e| {
            DatabaseError::ConnectionFailed(format!(
                "Failed to remove the stale migration temp file {}: {e}",
                tmp.display()
            ))
        })?;
    }

    if let Err(err) = export_and_verify(path, &tmp, key).await {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }

    // Stale WAL/SHM sidecars of the plaintext database. Closing the last
    // source connection normally checkpoints and removes them; delete
    // defensively so the encrypted replacement never inherits frames from
    // the old file.
    for sidecar in [sidecar_path(path, "-wal"), sidecar_path(path, "-shm")] {
        let _ = std::fs::remove_file(sidecar);
    }

    if let Err(err) = std::fs::rename(&tmp, path) {
        // Another process may have won the race and already swapped in an
        // encrypted, verified copy of this same database; per the concurrency
        // note above that counts as success (gatekeeper G1.3). Either way the
        // temp copy is removed so it cannot leak behind a failed rename.
        let concurrent_swap = !is_plaintext_sqlite_file(path);
        let _ = std::fs::remove_file(&tmp);
        if concurrent_swap {
            info!(
                "🔐 Database {db_file_path} was migrated concurrently by another process; \
                 the swapped-in copy is treated as done"
            );
            return Ok(false);
        }
        return Err(DatabaseError::ConnectionFailed(format!(
            "Failed to swap the encrypted database into place at {db_file_path}: {err}. \
             The plaintext original is untouched — retry after resolving the issue."
        )));
    }

    info!("🔐 Migrated the legacy plaintext database to SQLCipher encryption: {db_file_path}");
    Ok(true)
}

/// Export `src_path` (plaintext) into `tmp` (encrypted with `key`) on one
/// dedicated connection, then verify the copy before it may replace the
/// original.
async fn export_and_verify(src_path: &Path, tmp: &Path, key: &DbKey) -> DatabaseResult<()> {
    // ATTACH / sqlcipher_export / DETACH are per-connection, so this runs on
    // one dedicated connection (spike #3784 check 6) — never on a pool that
    // would round-robin the statements across connections that never saw the
    // ATTACH.
    let src = open_migration_connection(src_path, None).await?;
    export_and_verify_inner(src, src_path, tmp, key).await
}

async fn export_and_verify_inner(
    mut src: SqliteConnection,
    src_path: &Path,
    tmp: &Path,
    key: &DbKey,
) -> DatabaseResult<()> {
    let export = async {
        sqlx::query(&format!(
            "ATTACH DATABASE '{}' AS enc KEY '{}'",
            escape_sql_string(&tmp.to_string_lossy()),
            key.hex()
        ))
        .execute(&mut src)
        .await?;
        sqlx::query("SELECT sqlcipher_export('enc')")
            .execute(&mut src)
            .await?;
        sqlx::query("DETACH DATABASE enc").execute(&mut src).await?;
        Ok::<_, sqlx::Error>(())
    }
    .await;

    export.map_err(|e| {
        DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration of {} failed during export: {e}. The plaintext \
             original is untouched.",
            src_path.display()
        ))
    })?;

    // Verify the copy while the source is still open, so a mismatch can be
    // reported against real row counts.
    let mut tgt = open_migration_connection(tmp, Some(key))
        .await
        .map_err(|e| {
            DatabaseError::ConnectionFailed(format!(
                "SQLCipher migration verification failed: the encrypted copy at {} could \
             not be opened with the key: {e}. The plaintext original is untouched.",
                tmp.display()
            ))
        })?;
    let result = verify_encrypted_copy(&mut src, &mut tgt, src_path, tmp).await;
    // sqlx-sqlite shuts its worker thread down asynchronously, so a plain
    // drop can leave the Windows file handle open for a moment; await both
    // closes so the caller's rename/remove does not race an
    // ERROR_SHARING_VIOLATION (gatekeeper G1.3).
    let _ = tgt.close().await;
    let _ = src.close().await;
    result
}

/// Verify an exported encrypted copy: integrity, per-table row counts
/// against the plaintext source, and virtual-table set parity.
async fn verify_encrypted_copy(
    src: &mut SqliteConnection,
    tgt: &mut SqliteConnection,
    src_path: &Path,
    tmp: &Path,
) -> DatabaseResult<()> {
    let integrity: (String,) = sqlx::query_as("PRAGMA integrity_check")
        .fetch_one(&mut *tgt)
        .await
        .map_err(|e| {
            DatabaseError::ConnectionFailed(format!(
                "SQLCipher migration verification failed: integrity_check on {} errored: \
                 {e}. The plaintext original is untouched.",
                tmp.display()
            ))
        })?;
    if integrity.0 != "ok" {
        return Err(DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration verification failed: integrity_check on {} returned \
             {:?} — the plaintext original is untouched.",
            tmp.display(),
            integrity.0
        )));
    }

    let src_tables = table_counts(src).await?;
    let tgt_tables = table_counts(tgt).await?;
    if src_tables != tgt_tables {
        return Err(DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration verification failed: row counts differ (source \
             {src_tables:?} vs copy {tgt_tables:?}) — the plaintext original is \
             untouched at {}.",
            src_path.display()
        )));
    }

    // Virtual tables (vec0 embeddings and friends) are not counted, but their
    // set must survive the export unchanged; the sqlite-vec auto-extension is
    // registered process-wide before migration connections open.
    let src_virtual = virtual_table_names(src).await?;
    let tgt_virtual = virtual_table_names(tgt).await?;
    if src_virtual != tgt_virtual {
        return Err(DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration verification failed: virtual tables differ (source \
             {src_virtual:?} vs copy {tgt_virtual:?}) — the plaintext original is \
             untouched at {}.",
            src_path.display()
        )));
    }

    Ok(())
}

async fn open_migration_connection(
    path: &Path,
    key: Option<&DbKey>,
) -> DatabaseResult<SqliteConnection> {
    let url = crate::utils::sqlite::format_sqlite_url(&path.to_string_lossy());
    let mut opts = SqliteConnectOptions::from_str(&url)
        .map_err(|e| {
            DatabaseError::ConnectionFailed(format!(
                "Invalid database path {}: {e}",
                path.display()
            ))
        })?
        .busy_timeout(Duration::from_secs(5))
        // sqlx-sqlite only passes SQLITE_OPEN_CREATE when create_if_missing
        // is set, and ATTACH of the (not yet existing) encrypted temp copy
        // then fails with CANTOPEN (code 14) — verified empirically for the
        // #3789 migration. Both migration connections operate on files whose
        // existence is guaranteed (the source is checked by the caller, the
        // temp copy is created by sqlcipher_export), and the verification
        // below catches any surprise, so permissive open flags are safe here.
        .create_if_missing(true);
    if let Some(k) = key {
        opts = opts.pragma("key", k.pragma_value());
    }
    SqliteConnection::connect_with(&opts)
        .await
        .map_err(|e| DatabaseError::ConnectionFailed(e.to_string()))
}

/// Row counts of every user table (virtual tables and `sqlite_%` internals
/// excluded), ordered by name — comparable across two connections.
async fn table_counts(conn: &mut SqliteConnection) -> DatabaseResult<Vec<(String, i64)>> {
    let mut counts = Vec::new();
    for name in user_table_names(conn).await? {
        let quoted = format!("\"{}\"", name.replace('"', "\"\""));
        let count: (i64,) = sqlx::query_as(&format!("SELECT COUNT(*) FROM {quoted}"))
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| {
                DatabaseError::ConnectionFailed(format!(
                    "SQLCipher migration verification: COUNT(*) on table {name} failed: {e}"
                ))
            })?;
        counts.push((name, count.0));
    }
    Ok(counts)
}

async fn user_table_names(conn: &mut SqliteConnection) -> DatabaseResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
           AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' \
         ORDER BY name",
    )
    .fetch_all(conn)
    .await
    .map_err(|e| {
        DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration verification: listing tables failed: {e}"
        ))
    })?;
    Ok(rows.into_iter().map(|(name,)| name).collect())
}

async fn virtual_table_names(conn: &mut SqliteConnection) -> DatabaseResult<Vec<String>> {
    let rows: Vec<(String,)> = sqlx::query_as(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND sql LIKE 'CREATE VIRTUAL TABLE%' \
         ORDER BY name",
    )
    .fetch_all(conn)
    .await
    .map_err(|e| {
        DatabaseError::ConnectionFailed(format!(
            "SQLCipher migration verification: listing virtual tables failed: {e}"
        ))
    })?;
    Ok(rows.into_iter().map(|(name,)| name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Env-var tests must not race each other inside the shared lib-test
    /// process; the integration suite uses the same lock pattern.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    const VALID_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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

    fn temp_dir(tag: &str) -> tempfile::TempDir {
        tempfile::tempdir().expect("temp dir")
    }

    #[test]
    fn validate_key_hex_accepts_only_64_hex_chars() {
        assert_eq!(validate_key_hex(VALID_KEY).as_deref(), Some(VALID_KEY));
        assert_eq!(
            validate_key_hex(&VALID_KEY.to_uppercase()).as_deref(),
            Some(VALID_KEY)
        );
        assert_eq!(
            validate_key_hex(&format!("  {VALID_KEY}\n")).as_deref(),
            Some(VALID_KEY)
        );
        assert_eq!(validate_key_hex(&VALID_KEY[..63]), None);
        assert_eq!(validate_key_hex(&format!("{VALID_KEY}a")), None);
        assert_eq!(validate_key_hex(&"z".repeat(64)), None);
        assert_eq!(validate_key_hex(""), None);
    }

    #[test]
    fn generate_key_hex_is_64_lowercase_hex_and_unique() {
        let a = generate_key_hex().expect("generate");
        let b = generate_key_hex().expect("generate");
        assert_eq!(a.len(), 64);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_ne!(a, b);
    }

    #[test]
    fn db_key_pragma_value_is_quoted_and_escapes_quotes() {
        let key = DbKey::from_hex(VALID_KEY.to_string());
        assert_eq!(key.pragma_value(), format!("'{VALID_KEY}'"));
        let tricky = DbKey::from_hex("ab'.cd".to_string());
        assert_eq!(tricky.pragma_value(), "'ab''.cd'");
    }

    #[test]
    fn db_key_debug_hides_the_key() {
        let key = DbKey::from_hex(VALID_KEY.to_string());
        let debug = format!("{key:?}");
        assert!(debug.contains("64-char hex key"), "got {debug}");
        assert!(!debug.contains(VALID_KEY), "key leaked into Debug: {debug}");
    }

    #[test]
    fn is_plaintext_detects_the_sqlite_magic_header() {
        let dir = temp_dir("magic");
        let path = dir.path().join("plain.db");

        // Missing file.
        assert!(!is_plaintext_sqlite_file(&path));

        // Shorter than 16 bytes.
        std::fs::write(&path, b"SQLite fo").unwrap();
        assert!(!is_plaintext_sqlite_file(&path));

        // Plaintext header.
        let mut plaintext = PLAINTEXT_MAGIC.to_vec();
        plaintext.extend_from_slice(&[0u8; 64]);
        std::fs::write(&path, &plaintext).unwrap();
        assert!(is_plaintext_sqlite_file(&path));

        // Encrypted (random salt) header.
        std::fs::write(&path, [0xabu8; 80]).unwrap();
        assert!(!is_plaintext_sqlite_file(&path));
    }

    #[test]
    fn migration_and_sidecar_paths_are_sibling_names() {
        let db = Path::new("/tmp/data/libragent_v2.db");
        assert_eq!(
            migration_tmp_path(db),
            PathBuf::from("/tmp/data/libragent_v2.db.sqlcipher-mig.tmp")
        );
        assert_eq!(
            sidecar_path(db, "-wal"),
            PathBuf::from("/tmp/data/libragent_v2.db-wal")
        );
        assert_eq!(
            sidecar_path(db, "-shm"),
            PathBuf::from("/tmp/data/libragent_v2.db-shm")
        );
    }

    #[test]
    fn resolve_db_key_prefers_validated_env_override() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("env-key");
        let _env = EnvGuard::set(&[
            ("LIBRAGENT_DB_KEY", Some(VALID_KEY)),
            ("LIBRAGENT_DATA_DIR", Some(dir.path().to_str().unwrap())),
        ]);
        let key = resolve_db_key().expect("env key resolves");
        assert_eq!(key.hex(), VALID_KEY);

        // Malformed env key fails closed with an actionable message.
        let _env = EnvGuard::set(&[("LIBRAGENT_DB_KEY", Some("not-a-key"))]);
        let err = resolve_db_key().expect_err("malformed env key fails");
        let msg = format!("{err}");
        assert!(msg.contains("LIBRAGENT_DB_KEY"), "got {msg}");
        assert!(msg.contains("64 hexadecimal"), "got {msg}");
    }

    #[test]
    fn resolve_db_key_falls_back_to_keyfile_without_keychain() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("keyfile");
        let _env = EnvGuard::set(&[
            ("LIBRAGENT_DB_KEY", None),
            // Point the profile data dir at a writable temp dir; the keychain
            // itself may or may not exist on this machine, so only assert the
            // keyfile branch when the keychain is genuinely unavailable.
            ("LIBRAGENT_DATA_DIR", Some(dir.path().to_str().unwrap())),
        ]);
        let key = resolve_db_key().expect("key resolves");
        assert_eq!(key.hex().len(), 64);
        let keyfile = dir.path().join(KEYFILE_NAME);
        if keyfile.exists() {
            assert_eq!(std::fs::read_to_string(&keyfile).unwrap(), key.hex());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&keyfile).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600, "keyfile must be owner-only");
            }
        }
    }

    #[test]
    fn resolve_db_key_isolated_data_dir_uses_its_own_keyfile() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = temp_dir("isolated-data-dir");
        let _env = EnvGuard::set(&[
            ("LIBRAGENT_DB_KEY", None),
            ("LIBRAGENT_DATA_DIR", Some(dir.path().to_str().unwrap())),
        ]);
        let key = resolve_db_key().expect("isolated key resolves");
        // With an isolated data dir the host OS keychain must be bypassed:
        // the key comes from — and lands in — the isolated keyfile even when
        // the keychain is available and holds a key for the profile, so E2E,
        // bench, and nested dev runs never touch real keychain entries
        // (gatekeeper G1.2).
        let keyfile = dir.path().join(KEYFILE_NAME);
        assert!(
            keyfile.exists(),
            "an isolated data dir must create its own keyfile"
        );
        assert_eq!(std::fs::read_to_string(&keyfile).unwrap(), key.hex());
    }

    #[test]
    fn map_connect_error_flags_wrong_key_with_recovery_hint() {
        let err = map_connect_error("/tmp/x.db", "file is not a database");
        let msg = format!("{err}");
        assert!(msg.contains("does not match /tmp/x.db"), "got {msg}");
        assert!(msg.contains("LIBRAGENT_DB_KEY"), "got {msg}");
        assert!(msg.contains(KEY_SERVICE), "got {msg}");

        let other = map_connect_error("/tmp/x.db", "disk I/O error");
        assert!(format!("{other}").contains("disk I/O error"));
    }

    #[test]
    fn escape_sql_string_doubles_single_quotes() {
        assert_eq!(escape_sql_string("a'b"), "a''b");
        assert_eq!(escape_sql_string("plain"), "plain");
    }
}
