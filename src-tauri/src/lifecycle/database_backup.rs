use chrono::Utc;
use log::{info, warn};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Statement};
use std::fs;
use std::path::{Path, PathBuf};

use super::database_error::{DatabaseError, DatabaseResult};

/// Owner-only permissions on a backup file (#3790): the shared helper
/// `utils::permissions::harden_existing_file` covers Unix `0600` and the
/// Windows protected current-user DACL; failures warn, never abort.
fn harden_backup_file(path: &Path) {
    if let Err(e) = crate::utils::permissions::harden_existing_file(path) {
        warn!("🔓 Failed to harden {}: {e}", path.display());
    }
}

/// Maximum number of backups to keep
const MAX_BACKUPS: usize = 5;

/// Backup manager for database files
pub struct BackupManager {
    db_path: PathBuf,
}

impl BackupManager {
    pub fn new(db_path: impl Into<PathBuf>) -> Self {
        let db_path = db_path.into();
        let backup_dir = db_path.parent().unwrap_or(Path::new(".")).join("backups");

        if let Err(e) = fs::create_dir_all(&backup_dir) {
            log::error!("Failed to create backup directory: {}", e);
        }

        Self { db_path }
    }

    fn get_backup_dir(&self) -> PathBuf {
        self.db_path
            .parent()
            .unwrap_or(Path::new("."))
            .join("backups")
    }

    /// Create a timestamped backup of the database using VACUUM INTO for WAL-safe snapshot.
    ///
    /// `VACUUM INTO` is the only reliable way to back up a WAL-mode SQLite database:
    /// it performs an atomic, consistent copy that includes all committed WAL data
    /// without requiring a checkpoint or file-level copy.
    pub async fn create_backup(&self, db: &DatabaseConnection) -> DatabaseResult<PathBuf> {
        let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
        let backup_dir = self.get_backup_dir();

        // Ensure backup directory exists
        if !backup_dir.exists() {
            fs::create_dir_all(&backup_dir).map_err(DatabaseError::IoError)?;
        }

        let file_stem = self
            .db_path
            .file_stem()
            .ok_or_else(|| DatabaseError::BackupFailed {
                path: self.db_path.display().to_string(),
                error: "Database path has no filename".to_string(),
            })?;

        let backup_path = backup_dir.join(format!(
            "{}.backup.{}.db",
            file_stem.to_string_lossy(),
            timestamp
        ));

        info!("📦 Creating WAL-safe backup: {}", backup_path.display());

        // VACUUM INTO performs an atomic, WAL-consistent copy — safe for WAL-mode databases.
        // Plain fs::copy would miss unflushed WAL frames and risk an inconsistent backup.
        // VACUUM INTO requires a string literal, so we must manually escape single quotes.
        let safe_path = backup_path.display().to_string().replace("'", "''");
        let sql = format!("VACUUM INTO '{}'", safe_path);
        db.execute(Statement::from_string(DbBackend::Sqlite, sql))
            .await
            .map_err(|e| {
                // A failed VACUUM INTO can leave a partial (often 0-byte) file.
                // Remove it so startup never mistakes a broken backup for a real one.
                if backup_path.exists() {
                    if let Err(remove_err) = fs::remove_file(&backup_path) {
                        warn!(
                            "⚠️ Failed to remove incomplete backup {}: {}",
                            backup_path.display(),
                            remove_err
                        );
                    }
                }
                DatabaseError::BackupFailed {
                    path: self.db_path.display().to_string(),
                    error: e.to_string(),
                }
            })?;

        info!("✅ Backup created successfully");

        // #3790: backups hold the whole conversation database; keep them
        // owner-only like the keyfile fallback does.
        harden_backup_file(&backup_path);

        // Cleanup old backups
        self.cleanup_old_backups()?;

        Ok(backup_path)
    }

    /// Re-encrypt legacy plaintext backup files in place so no readable
    /// database backup survives the SQLCipher rollout (#3790). Encrypted
    /// backups and non-SQLite files are left untouched; returns how many
    /// files were converted.
    pub async fn sanitize_legacy_backups(
        &self,
        key: &super::db_crypto::DbKey,
    ) -> DatabaseResult<usize> {
        let backup_dir = self.get_backup_dir();
        if !backup_dir.exists() {
            return Ok(0);
        }

        let mut sanitized = 0;
        for entry in fs::read_dir(&backup_dir).map_err(DatabaseError::IoError)? {
            let path = match entry {
                Ok(entry) => entry.path(),
                Err(_) => continue,
            };
            let is_backup_file = path
                .file_name()
                .and_then(|name| name.to_str())
                .map(|name| {
                    name.ends_with(".db")
                        || name.ends_with(".bak")
                        || name.ends_with(".before_restore")
                })
                .unwrap_or(false);
            if !is_backup_file || !super::db_crypto::is_plaintext_sqlite_file(&path) {
                continue;
            }

            info!(
                "🔐 Re-encrypting legacy plaintext backup {}",
                path.display()
            );
            // One corrupt file must not strand the remaining backups
            // (#3790 G1.3): warn per failed file and keep converting.
            if let Err(e) = super::db_crypto::migrate_legacy_plaintext_to_encrypted(
                &path.display().to_string(),
                key,
            )
            .await
            {
                warn!(
                    "🔓 Failed to re-encrypt legacy backup {}; leaving it as-is ({e})",
                    path.display()
                );
                continue;
            }
            harden_backup_file(&path);
            sanitized += 1;
        }

        // #3790 G1.3: restore_from_backup writes `*.before_restore` next to
        // the live database, not into backups/ — sanitize those sidecars too.
        for sidecar in [
            self.db_path.with_extension("db.before_restore"),
            self.db_path.with_extension("db.bak"),
        ] {
            if !super::db_crypto::is_plaintext_sqlite_file(&sidecar) {
                continue;
            }
            if let Err(e) = super::db_crypto::migrate_legacy_plaintext_to_encrypted(
                &sidecar.display().to_string(),
                key,
            )
            .await
            {
                warn!(
                    "🔓 Failed to re-encrypt sidecar {}; leaving it as-is ({e})",
                    sidecar.display()
                );
                continue;
            }
            harden_backup_file(&sidecar);
            sanitized += 1;
        }

        Ok(sanitized)
    }

    /// Find all backup files for this database
    pub fn find_backups(&self) -> DatabaseResult<Vec<PathBuf>> {
        let backup_dir = self.get_backup_dir();

        if !backup_dir.exists() {
            return Ok(Vec::new());
        }

        let stem = self
            .db_path
            .file_stem()
            .ok_or_else(|| {
                DatabaseError::IoError(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "Database path has no filename",
                ))
            })?
            .to_string_lossy();
        let pattern = format!("{}.backup.", stem);

        let mut backups: Vec<PathBuf> = fs::read_dir(&backup_dir)
            .map_err(DatabaseError::IoError)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with(&pattern))
                    .unwrap_or(false)
            })
            .collect();

        // Sort by modification time (newest first)
        backups.sort_by(|a, b| {
            let a_time = fs::metadata(a).and_then(|m| m.modified()).ok();
            let b_time = fs::metadata(b).and_then(|m| m.modified()).ok();
            b_time.cmp(&a_time)
        });

        Ok(backups)
    }

    /// Get the most recent backup
    pub fn get_latest_backup(&self) -> DatabaseResult<Option<PathBuf>> {
        let backups = self.find_backups()?;
        Ok(backups.into_iter().next())
    }

    /// Restore database from a backup
    pub fn restore_from_backup(&self, backup_path: &Path) -> DatabaseResult<()> {
        if !backup_path.exists() {
            return Err(DatabaseError::RestoreFailed {
                backup_path: backup_path.display().to_string(),
                error: "Backup file does not exist".into(),
            });
        }

        info!("🔄 Restoring from backup: {}", backup_path.display());

        // Create a backup of current state before restoring
        if self.db_path.exists() {
            let safety_backup = self.db_path.with_extension("db.before_restore");
            fs::copy(&self.db_path, &safety_backup).ok(); // Best effort
            info!("📦 Safety backup created: {}", safety_backup.display());
        }

        fs::copy(backup_path, &self.db_path).map_err(|e| DatabaseError::RestoreFailed {
            backup_path: backup_path.display().to_string(),
            error: e.to_string(),
        })?;

        // #3832: a stale -wal/-shm pair next to the live path survives the
        // copy above, and SQLite replays those old frames over the restored
        // file — intermittently "malformed database schema" (code 11) on
        // reopen. Drop the sidecars so the restored file opens clean.
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = self.db_path.as_os_str().to_os_string();
            sidecar.push(suffix);
            let sidecar = PathBuf::from(sidecar);
            match fs::remove_file(&sidecar) {
                Ok(()) => info!("🧹 Removed stale sidecar: {}", sidecar.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => warn!(
                    "⚠️ Failed to remove stale sidecar {}: {}",
                    sidecar.display(),
                    e
                ),
            }
        }

        info!("✅ Database restored successfully");

        Ok(())
    }

    /// Delete old backups, keeping only the most recent N
    fn cleanup_old_backups(&self) -> DatabaseResult<()> {
        let backups = self.find_backups()?;

        if backups.len() <= MAX_BACKUPS {
            return Ok(());
        }

        let to_delete = &backups[MAX_BACKUPS..];
        info!(
            "🧹 Cleaning up {} old backups (keeping {} most recent)",
            to_delete.len(),
            MAX_BACKUPS
        );

        for backup in to_delete {
            if let Err(e) = fs::remove_file(backup) {
                warn!("⚠️ Failed to delete old backup {}: {}", backup.display(), e);
            }
        }

        Ok(())
    }

    /// Check if any backups are available
    pub fn has_backups(&self) -> bool {
        self.find_backups()
            .ok()
            .map(|b| !b.is_empty())
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::sqlx::sqlite::SqliteConnectOptions;
    use sea_orm::SqlxSqliteConnector;
    use std::str::FromStr;

    const VALID_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// Both tests pin LIBRAGENT_DB_KEY; run them one at a time so one
    /// test's EnvGuard drop cannot unset the key under the other.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

    fn key_pragma() -> String {
        super::super::db_crypto::resolve_db_key()
            .expect("key resolves from env")
            .pragma_value()
    }

    async fn connect(path: &Path, encrypted: bool) -> DatabaseConnection {
        let url = format!("sqlite:{}", path.display());
        let mut opts = SqliteConnectOptions::from_str(&url)
            .expect("sqlite options")
            .create_if_missing(true);
        if encrypted {
            opts = opts.pragma("key", key_pragma());
        }
        let pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
            .connect_with(opts)
            .await
            .expect("connect");
        SqlxSqliteConnector::from_sqlx_sqlite_pool(pool)
    }

    async fn seed(conn: &DatabaseConnection) {
        conn.execute(Statement::from_string(
            DbBackend::Sqlite,
            "CREATE TABLE IF NOT EXISTS t (x INTEGER)",
        ))
        .await
        .expect("create table");
        for x in 1..=3 {
            conn.execute(Statement::from_string(
                DbBackend::Sqlite,
                format!("INSERT INTO t (x) VALUES ({x})"),
            ))
            .await
            .expect("insert");
        }
    }

    async fn row_count(conn: &DatabaseConnection) -> i64 {
        let row = conn
            .query_one(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT count(*) AS c FROM t",
            ))
            .await
            .expect("count")
            .expect("row");
        row.try_get::<i64>("", "c").expect("count value")
    }

    #[tokio::test]
    async fn create_backup_is_encrypted_owner_only_and_restorable() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::set(&[("LIBRAGENT_DB_KEY", Some(VALID_KEY))]);
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");

        let conn = connect(&db_path, true).await;
        seed(&conn).await;

        let backup = BackupManager::new(&db_path)
            .create_backup(&conn)
            .await
            .expect("backup");

        // The copy carries the SQLCipher header, not "SQLite format 3".
        assert!(
            !super::super::db_crypto::is_plaintext_sqlite_file(&backup),
            "backup must be encrypted: {}",
            backup.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&backup).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "backup must be owner-only");
        }

        // Readable with the key, contents intact.
        let keyed = connect(&backup, true).await;
        assert_eq!(row_count(&keyed).await, 3);

        // Restoring a second database from the encrypted backup round-trips.
        let other = dir.path().join("restored").join("test.db");
        std::fs::create_dir_all(other.parent().unwrap()).expect("restore dir");
        BackupManager::new(&other)
            .restore_from_backup(&backup)
            .expect("restore");
        let restored = connect(&other, true).await;
        assert_eq!(row_count(&restored).await, 3);
    }

    #[tokio::test]
    async fn restore_clears_stale_wal_and_shm_sidecars() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::set(&[("LIBRAGENT_DB_KEY", Some(VALID_KEY))]);
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");

        let conn = connect(&db_path, true).await;
        seed(&conn).await;

        let manager = BackupManager::new(&db_path);
        let backup = manager.create_backup(&conn).await.expect("backup");

        // #3833 G1.1: release the open handles before planting the stale
        // sidecars and restoring — on Windows an open SQLite handle locks
        // the db and its -wal/-shm, so overwriting them (or restoring over
        // the live path) would fail with a sharing violation.
        conn.close().await.expect("close");

        // Simulate the #3832 stale state: a -wal/-shm pair left next to the
        // live path by an earlier process, which SQLite would otherwise
        // replay over the restored file.
        let wal = dir.path().join("test.db-wal");
        let shm = dir.path().join("test.db-shm");
        std::fs::write(&wal, b"stale wal frames").expect("write stale wal");
        std::fs::write(&shm, b"stale shm").expect("write stale shm");

        manager.restore_from_backup(&backup).expect("restore");

        assert!(!wal.exists(), "restore must remove the stale -wal");
        assert!(!shm.exists(), "restore must remove the stale -shm");

        // The restored file opens clean with the backup contents.
        let restored = connect(&db_path, true).await;
        assert_eq!(row_count(&restored).await, 3);
    }

    #[tokio::test]
    async fn sanitize_legacy_backups_reencrypts_plaintext_and_skips_encrypted() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _env = EnvGuard::set(&[("LIBRAGENT_DB_KEY", Some(VALID_KEY))]);
        let dir = tempfile::tempdir().expect("temp dir");
        let db_path = dir.path().join("test.db");
        let backups = dir.path().join("backups");
        std::fs::create_dir_all(&backups).expect("backups dir");

        // A legacy plaintext backup from a pre-SQLCipher run.
        let plain = backups.join("test.backup.20250101_000000.db");
        let plain_conn = connect(&plain, false).await;
        seed(&plain_conn).await;
        assert!(super::super::db_crypto::is_plaintext_sqlite_file(&plain));

        // An already-encrypted backup that must be left alone.
        let enc = backups.join("test.backup.20250202_000000.db");
        let enc_conn = connect(&enc, true).await;
        seed(&enc_conn).await;

        // #3790 G1.2: Windows refuses to rename over an open SQLite handle,
        // so release both connections before sanitize re-encrypts in place.
        plain_conn.close().await.expect("close plain");
        enc_conn.close().await.expect("close enc");

        let sanitized = BackupManager::new(&db_path)
            .sanitize_legacy_backups(&super::super::db_crypto::resolve_db_key().expect("key"))
            .await
            .expect("sanitize");
        assert_eq!(sanitized, 1, "only the plaintext backup converts");

        assert!(!super::super::db_crypto::is_plaintext_sqlite_file(&plain));
        let reencrypted = connect(&plain, true).await;
        assert_eq!(row_count(&reencrypted).await, 3, "data survives conversion");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&plain).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "converted backup must be owner-only");
        }

        let still_enc = connect(&enc, true).await;
        assert_eq!(row_count(&still_enc).await, 3);
    }
}
