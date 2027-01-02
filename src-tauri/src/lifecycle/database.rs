use crate::db_schema_validator::validate_schema;
use crate::lifecycle::schema_version;
use crate::migration::{Migrator, MigratorTrait};
use log::{error, info, warn};
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqliteSynchronous};
use sea_orm::{
    ConnectionTrait, DatabaseBackend, DatabaseConnection, SqlxSqliteConnector, Statement,
};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::str::FromStr;
use std::sync::Once;
use std::time::{Duration, Instant};

use super::database_backup::BackupManager;
use super::database_error::{DatabaseError, DatabaseResult};
use super::migration_verifier::MigrationVerifier;

const SQLITE_POOL_MIN_CONNECTIONS: u32 = 1;
const SQLITE_POOL_MAX_CONNECTIONS: u32 = 8;
const SQLITE_POOL_ACQUIRE_TIMEOUT_SECS: u64 = 15;
/// Negative `cache_size` is kibibytes. 32 MiB keeps hot pages in memory for a local agent DB.
const SQLITE_CACHE_SIZE_KIB: i64 = -32_768;

/// Extract the filesystem path from a `sqlite://` URL, stripping any query parameters.
///
/// Returns `None` when the URL does not start with `sqlite://`.
/// This is a module-level helper so callers (e.g. `mod.rs` quarantine logic)
/// can reuse the same extraction logic without duplicating the string manipulation.
pub fn extract_db_file_path(db_url: &str) -> Option<&str> {
    db_url
        .strip_prefix("sqlite://")
        .and_then(|p| p.split('?').next())
}

/// Register the sqlite-vec extension for virtual table migrations (`vec0`).
///
/// Safe to call from Windows-safe standalone integration tests that run
/// `Migrator` without going through app startup.
pub fn register_sqlite_vec() {
    static REGISTER_SQLITE_VEC: Once = Once::new();

    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        libsqlite3_sys::sqlite3_auto_extension(Some(std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                *mut libsqlite3_sys::sqlite3,
                *mut *mut i8,
                *const libsqlite3_sys::sqlite3_api_routines,
            ) -> i32,
        >(
            sqlite_vec::sqlite3_vec_init as *const ()
        )));
    });
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserDataSummary {
    pub sessions: i64,
    pub messages: i64,
    pub planning_goals: i64,
    pub planning_todos: i64,
    pub settings: i64,
    pub mcp_servers: i64,
    pub assistants: i64,
}

impl UserDataSummary {
    pub fn meaningful_score(&self) -> i64 {
        self.sessions
            + self.messages
            + self.planning_goals
            + self.planning_todos
            + self.settings
            + self.mcp_servers
    }

    pub fn has_meaningful_user_data(&self) -> bool {
        self.meaningful_score() > 0
    }
}

fn validate_sqlite_identifier(identifier: &str) -> DatabaseResult<()> {
    if identifier.is_empty()
        || !identifier
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(DatabaseError::ConnectionFailed(format!(
            "Invalid SQLite identifier format: {identifier:?}"
        )));
    }

    Ok(())
}

async fn connect_existing_database(db_file_path: &str) -> DatabaseResult<DatabaseConnection> {
    connect_sqlite_database(db_file_path, false, SQLITE_POOL_MAX_CONNECTIONS).await
}

/// Open a SQLite file with the same runtime pragmas the app uses at startup.
///
/// Tests use this to assert WAL, `synchronous=NORMAL`, and the page cache.
pub async fn connect_sqlite_with_app_pragmas(
    db_file_path: &str,
    create_if_missing: bool,
) -> DatabaseResult<DatabaseConnection> {
    connect_sqlite_database(db_file_path, create_if_missing, SQLITE_POOL_MAX_CONNECTIONS).await
}

/// Open a file database with the app's runtime pragmas on a single pooled
/// connection — the same connection shape `init_database` uses for startup
/// migrations. Tests that run `Migrator::up` themselves need this: a
/// table-rebuild migration's statements would hop across a multi-connection
/// pool, and the transaction's connection would read the pre-drop schema at
/// `ALTER TABLE ... RENAME TO` (#3798 CI: "there is already another table or
/// index with this name: sessions").
pub async fn connect_sqlite_single_connection(
    db_file_path: &str,
) -> DatabaseResult<DatabaseConnection> {
    connect_sqlite_database(db_file_path, true, SQLITE_POOL_MIN_CONNECTIONS).await
}

async fn connect_sqlite_database(
    db_file_path: &str,
    create_if_missing: bool,
    max_connections: u32,
) -> DatabaseResult<DatabaseConnection> {
    // SQLCipher at rest (#3789): the sqlite-vec auto-extension must be
    // registered before any connection opens (init_database already calls it;
    // doing it here too keeps every other caller safe, including the
    // migration connection that recreates vec0 virtual tables).
    register_sqlite_vec();

    // In-memory databases have no on-disk content to protect; file databases
    // get the resolved key on every pooled connection.
    let db_key = if db_file_path.is_empty() || db_file_path == ":memory:" {
        None
    } else {
        Some(super::db_crypto::resolve_db_key()?)
    };

    // #3853: announce the heavy phase before it starts — the frontend startup
    // gate shows "Encrypting database…" while this runs. Only emitted while
    // startup is in progress; later connection reopens must not push the
    // status backwards.
    crate::lifecycle::startup_status::set_phase_during_startup(
        crate::lifecycle::startup_status::StartupPhase::EncryptingDb,
    );

    // One-time legacy migration: plaintext database → verified encrypted
    // copy → atomic in-place swap. No-op for new or already-encrypted files.
    if let Some(key) = &db_key {
        if super::db_crypto::is_plaintext_sqlite_file(std::path::Path::new(db_file_path)) {
            super::db_crypto::migrate_legacy_plaintext_to_encrypted(db_file_path, key).await?;
        }
    }

    // NOTE: legacy-backup re-encryption (#3790) intentionally does NOT run
    // here anymore. It used to block every startup inside
    // `connect_sqlite_database`; #3853 moved it to the post-startup
    // `spawn_startup_maintenance_tasks` so a full backup re-encryption scan
    // no longer delays the first window. The explicit caller in
    // `database_backup.rs` (the sanitize_backups command) is unaffected.

    let db_url_formatted = crate::utils::sqlite::format_sqlite_url(db_file_path);
    let mut sqlite_opts = SqliteConnectOptions::from_str(&db_url_formatted)
        .map_err(|e| DatabaseError::ConnectionFailed(format!("Invalid SQLite path: {e}")))?
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5))
        // WAL + NORMAL syncs at checkpoint. App and OS crashes stay consistent;
        // a power loss can drop transactions committed since the last checkpoint.
        // That is the SQLite-recommended setting for WAL and avoids a FULL fsync per commit.
        .synchronous(SqliteSynchronous::Normal)
        .pragma("cache_size", SQLITE_CACHE_SIZE_KIB.to_string())
        .pragma("temp_store", "MEMORY")
        // Enforce ON DELETE CASCADE / FK checks declared in migrations.
        // SQLite defaults to OFF; sqlx may enable this, but we set it explicitly.
        .foreign_keys(true)
        .create_if_missing(create_if_missing);

    if let Some(key) = &db_key {
        // sqlx pre-orders the `key` pragma ahead of the other pragmas, so
        // every pooled connection — including ones created lazily later —
        // opens the database encrypted (spike #3784 REPORT.md, check 2). A
        // wrong key fails closed through map_connect_error below.
        sqlite_opts = sqlite_opts.pragma("key", key.pragma_value());
    }

    let sqlx_pool = sea_orm::sqlx::sqlite::SqlitePoolOptions::new()
        .min_connections(SQLITE_POOL_MIN_CONNECTIONS)
        .max_connections(max_connections)
        .acquire_timeout(Duration::from_secs(SQLITE_POOL_ACQUIRE_TIMEOUT_SECS))
        .connect_with(sqlite_opts)
        .await
        .map_err(|e| super::db_crypto::map_connect_error(db_file_path, e))?;

    Ok(SqlxSqliteConnector::from_sqlx_sqlite_pool(sqlx_pool))
}

async fn table_exists(db: &DatabaseConnection, table_name: &str) -> DatabaseResult<bool> {
    validate_sqlite_identifier(table_name)?;

    let result = db
        .query_one(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT name FROM sqlite_master WHERE type='table' AND name=?",
            [table_name.into()],
        ))
        .await?;

    Ok(result.is_some())
}

async fn count_rows_if_table_exists(
    db: &DatabaseConnection,
    table_name: &str,
) -> DatabaseResult<i64> {
    validate_sqlite_identifier(table_name)?;

    if !table_exists(db, table_name).await? {
        return Ok(0);
    }

    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            format!("SELECT COUNT(*) as row_count FROM {table_name}"),
        ))
        .await?;

    match row {
        Some(row) => row
            .try_get("", "row_count")
            .map_err(|e| DatabaseError::ConnectionFailed(format!("Failed to read row_count: {e}"))),
        None => Ok(0),
    }
}

/// Stop startup when the DB records migrations this build does not know.
///
/// An older app opening a newer-schema DB must not migrate it, back it up,
/// rename it, or create a replacement — it must fail with a clear error so
/// the user can update the app instead of losing access to their data.
pub async fn ensure_schema_not_from_future(
    db: &DatabaseConnection,
    db_file_path: &str,
) -> DatabaseResult<()> {
    if !table_exists(db, "seaql_migrations").await? {
        // Fresh database (or pre-migration table state): nothing from the future.
        return Ok(());
    }

    let rows = db
        .query_all(Statement::from_string(
            DatabaseBackend::Sqlite,
            "SELECT version FROM seaql_migrations".to_string(),
        ))
        .await?;

    let known: std::collections::HashSet<String> = Migrator::migrations()
        .iter()
        .map(|m| m.name().to_string())
        .collect();
    let latest_known_migration = Migrator::migrations()
        .last()
        .map(|m| m.name().to_string())
        .unwrap_or_else(|| "<none>".to_string());

    let mut unknown: Vec<String> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        match row.try_get::<String>("", "version") {
            Ok(version) => {
                if !known.contains(&version) {
                    unknown.push(version);
                }
            }
            // An undecodable row is a schema anomaly, not proof that nothing
            // comes from the future — surface it instead of skipping silently.
            Err(e) => unknown.push(format!("<unreadable migration row #{index}: {e}>")),
        }
    }

    if unknown.is_empty() {
        return Ok(());
    }

    unknown.sort();
    Err(DatabaseError::SchemaTooNew {
        db_path: db_file_path.to_string(),
        build_version: env!("CARGO_PKG_VERSION").to_string(),
        latest_known_migration,
        unknown_migrations: unknown.join(", "),
    })
}

async fn integrity_check_ok(db_file_path: &str) -> DatabaseResult<bool> {
    let db = connect_existing_database(db_file_path).await?;
    let row = db
        .query_one(Statement::from_string(
            DatabaseBackend::Sqlite,
            "PRAGMA integrity_check".to_string(),
        ))
        .await?;

    match row {
        Some(row) => {
            let result: String = row.try_get("", "integrity_check").map_err(|e| {
                DatabaseError::ConnectionFailed(format!(
                    "Failed to read integrity_check result: {e}"
                ))
            })?;
            Ok(result == "ok")
        }
        None => Ok(false),
    }
}

fn remove_sqlite_sidecars(db_file_path: &str) {
    for suffix in ["-wal", "-shm"] {
        let sidecar_path = format!("{db_file_path}{suffix}");
        if Path::new(&sidecar_path).exists() {
            if let Err(err) = std::fs::remove_file(&sidecar_path) {
                warn!(
                    "⚠️ Failed to remove SQLite sidecar {}: {}",
                    sidecar_path, err
                );
            }
        }
    }
}

pub async fn inspect_user_data_summary(db_file_path: &str) -> DatabaseResult<UserDataSummary> {
    if !Path::new(db_file_path).exists() {
        return Ok(UserDataSummary::default());
    }

    let db = connect_existing_database(db_file_path).await?;

    Ok(UserDataSummary {
        sessions: count_rows_if_table_exists(&db, "sessions").await?,
        messages: count_rows_if_table_exists(&db, "messages").await?,
        planning_goals: count_rows_if_table_exists(&db, "planning_goals").await?,
        planning_todos: count_rows_if_table_exists(&db, "planning_todos").await?,
        settings: count_rows_if_table_exists(&db, "settings").await?,
        mcp_servers: count_rows_if_table_exists(&db, "mcp_servers").await?,
        assistants: count_rows_if_table_exists(&db, "assistants").await?,
    })
}

pub async fn maybe_restore_quarantined_database(db_url: &str) -> DatabaseResult<()> {
    let db_file_path = match extract_db_file_path(db_url) {
        Some(path) => path,
        None => return Ok(()),
    };

    let quarantine_path = format!("{db_file_path}.incompatible");
    if !Path::new(db_file_path).exists() || !Path::new(&quarantine_path).exists() {
        return Ok(());
    }

    let current_summary = inspect_user_data_summary(db_file_path).await?;
    let quarantined_summary = inspect_user_data_summary(&quarantine_path).await?;

    if current_summary.has_meaningful_user_data() {
        info!(
            "ℹ️ Active DB already contains user data, skipping quarantined DB restore: current={:?} quarantined={:?}",
            current_summary, quarantined_summary
        );
        return Ok(());
    }

    if !quarantined_summary.has_meaningful_user_data() {
        info!(
            "ℹ️ Quarantined DB has no recoverable user data, skipping restore: {:?}",
            quarantined_summary
        );
        return Ok(());
    }

    if !integrity_check_ok(&quarantine_path).await? {
        warn!(
            "⚠️ Quarantined DB failed integrity_check, refusing automatic restore: {}",
            quarantine_path
        );
        return Ok(());
    }

    warn!(
        "⚠️ Restoring quarantined DB because active DB appears empty: current={:?} quarantined={:?}",
        current_summary, quarantined_summary
    );

    remove_sqlite_sidecars(db_file_path);
    std::fs::copy(&quarantine_path, db_file_path).map_err(DatabaseError::IoError)?;

    info!(
        "✅ Restored quarantined DB back to active path: {} <- {}",
        db_file_path, quarantine_path
    );

    Ok(())
}

pub async fn init_database(db_url: &str) -> DatabaseResult<DatabaseConnection> {
    // Register sqlite-vec extension before any database connections are opened
    register_sqlite_vec();

    // Extract file path from URL (strip sqlite:// prefix and query params)
    let db_file_path = extract_db_file_path(db_url)
        .ok_or_else(|| DatabaseError::ConnectionFailed("Invalid database URL format".into()))?;

    // Create backup manager
    let backup_manager = BackupManager::new(db_file_path);

    // Ensure parent directory exists before connecting
    if let Some(parent) = std::path::Path::new(db_file_path).parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            error!("Failed to create parent directory for DB: {err}");
        }
    }

    // SQLite migration PRAGMAs are connection-local. Run startup migrations on a
    // single connection so table-rebuild migrations don't hop across pooled
    // connections and fail nondeterministically.
    let migration_db =
        connect_sqlite_database(db_file_path, true, SQLITE_POOL_MIN_CONNECTIONS).await?;

    info!("✅ Database connected (WAL mode): {db_file_path}");

    // Refuse a schema that this build does not know before any write happens
    // (no backup, no rename, no new DB). See issue #2618.
    ensure_schema_not_from_future(&migration_db, db_file_path).await?;

    // Pending migrations come from SeaORM's `seaql_migrations` tracking — not from
    // `schema_version` (which is a secondary bookkeeping table and can lag or drift).
    // Warm startups with zero pending migrations typically take ~0–1ms in Migrator::up;
    // the expensive part is VACUUM INTO, so only back up when work is actually pending.
    let (has_pending_migrations, pending_count_label) =
        match Migrator::get_pending_migrations(&migration_db).await {
            Ok(pending) => {
                let count = pending.len();
                (count > 0, count.to_string())
            }
            Err(e) => {
                warn!(
                    "⚠️ Could not list pending migrations (treating as pending): {}",
                    e
                );
                (true, "unknown".to_string())
            }
        };
    if has_pending_migrations {
        info!("🧩 Pending migrations: {pending_count_label}");
    }

    // Create backup before migration using VACUUM INTO (WAL-safe) — only when needed.
    let backup_path = if has_pending_migrations {
        info!("📦 Creating backup before migration...");
        // #3853: announce the heavy phase before it starts — the frontend
        // startup gate shows "Backing up database…".
        crate::lifecycle::startup_status::set_phase_during_startup(
            crate::lifecycle::startup_status::StartupPhase::BackingUp,
        );
        let backup_start = Instant::now();
        let path = match backup_manager.create_backup(&migration_db).await {
            Ok(p) => {
                info!("✅ Backup created: {}", p.display());
                Some(p)
            }
            Err(e) => {
                crate::state::log_startup_phase(
                    "db_vacuum_backup",
                    Some(backup_start.elapsed().as_millis()),
                );
                error!("❌ Backup failed before migration: {e}");
                error!("❌ Aborting startup — migrating without a verified backup is unsafe.");
                return Err(e);
            }
        };
        crate::state::log_startup_phase(
            "db_vacuum_backup",
            Some(backup_start.elapsed().as_millis()),
        );
        path
    } else {
        info!("⏭️ Skipping VACUUM INTO backup (no pending migrations)");
        crate::state::log_startup_phase("db_vacuum_backup", None);
        None
    };

    // Verify migration file integrity before running.
    // NOTE: Migration .rs source files are only available in development builds.
    // In release builds the source directory won't exist, so verification is skipped
    // gracefully. The MigrationVerifier already handles a missing directory with Ok(()).
    info!("🔍 Verifying migration file integrity...");
    let migration_dir = std::env::current_dir()
        .ok()
        .and_then(|mut p| {
            p.push("migration");
            p.push("src");
            if p.exists() {
                Some(p.to_string_lossy().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "./migration/src".to_string());

    let verifier = MigrationVerifier::new(migration_db.clone(), migration_dir);

    // Verify existing migrations (skip on first run or when source dir is absent)
    let verify_start = Instant::now();
    match verifier.verify_all_migrations().await {
        Ok(()) => info!("✅ Migration integrity verified"),
        Err(verification_error) => {
            // In release builds the migration source directory is not bundled,
            // so a "directory not found" situation is expected and harmless.
            // Only treat as fatal if the verifier actually found a checksum mismatch.
            if verification_error.contains("was modified") {
                error!(
                    "❌ Migration integrity check failed: {}",
                    verification_error
                );
                return Err(DatabaseError::MigrationModified {
                    migration: "multiple".into(),
                    expected_hash: "see_log".into(),
                    found_hash: verification_error,
                });
            } else {
                warn!(
                    "⚠️ Migration verification skipped (source files unavailable): {}",
                    verification_error
                );
            }
        }
    }
    crate::state::log_startup_phase(
        "db_migration_verify",
        Some(verify_start.elapsed().as_millis()),
    );

    // Always call Migrator::up — SeaORM applies only pending migrations via seaql_migrations.
    // Do not skip based on schema_version count (that can hide real pending work).
    if has_pending_migrations {
        info!("🚀 Running database migrations...");
        // #3853: announce the heavy phase before it starts — the frontend
        // startup gate shows "Migrating database…".
        crate::lifecycle::startup_status::set_phase_during_startup(
            crate::lifecycle::startup_status::StartupPhase::Migrating,
        );
    } else {
        info!("✅ No pending migrations (Migrator::up is a no-op check)");
    }
    let start = Instant::now();
    let migration_result = Migrator::up(&migration_db, None).await;
    let execution_time_ms = start.elapsed().as_millis() as i64;
    crate::state::log_startup_phase("db_migrator_up", Some(execution_time_ms as u128));

    // Handle migration result
    let mut db = match migration_result {
        Ok(_) => {
            if has_pending_migrations {
                info!("✅ Database migrations applied ({}ms)", execution_time_ms);
            } else {
                info!(
                    "✅ Migration check complete ({}ms, no pending work)",
                    execution_time_ms
                );
            }

            // Update schema version
            let version = env!("CARGO_PKG_VERSION");
            let migration_count = Migrator::migrations().len() as i32;

            // Compute overall checksum using SHA-256 (consistent with migration_verifier)
            let all_versions: Vec<String> = Migrator::migrations()
                .iter()
                .map(|m| m.name().to_string())
                .collect();

            let overall_checksum = {
                let mut hasher = Sha256::new();
                hasher.update(all_versions.join(",").as_bytes());
                format!("{:x}", hasher.finalize())
            };

            if let Err(e) = verifier
                .update_schema_version(version, migration_count, &overall_checksum)
                .await
            {
                warn!("⚠️ Failed to update schema version: {}", e);
            } else {
                info!(
                    "✅ Schema version updated: v{} ({} migrations)",
                    version, migration_count
                );
            }

            migration_db
        }
        Err(e) => {
            error!("❌ Database migration failed: {}", e);

            // Return error with backup info instead of panic
            return Err(DatabaseError::MigrationFailed {
                migration: "unknown".into(),
                error: e.to_string(),
                backup_path: backup_path.map(|p| p.display().to_string()),
            });
        }
    };

    drop(verifier);

    if SQLITE_POOL_MAX_CONNECTIONS > SQLITE_POOL_MIN_CONNECTIONS {
        info!("🔄 Reopening database with pooled connections after migration initialization");
        db.close().await.map_err(|e| {
            DatabaseError::ConnectionFailed(format!("Failed to close migration DB connection: {e}"))
        })?;
        db = connect_sqlite_database(db_file_path, true, SQLITE_POOL_MAX_CONNECTIONS).await?;
    }

    // Validate schema after migrations (warnings only, don't fail)
    if let Err(validation_err) = validate_schema(&db).await {
        warn!("⚠️ Schema validation failed: {}", validation_err);
        warn!("⚠️ Some features may not work correctly");
        // Don't fail — just warn and continue
    } else {
        info!("✅ Database schema validated");
    }

    // Log schema version info and check for migration count mismatch.
    let expected_count = Migrator::migrations().len() as i32;
    match schema_version::get_current_schema_version(&db).await {
        Ok(Some(rec)) => {
            if rec.migration_count != expected_count {
                warn!(
                    "⚠️ Migration count mismatch: schema_version records {} but Migrator has {} \
                    — schema_version will be refreshed on next successful startup",
                    rec.migration_count, expected_count
                );
            } else {
                info!(
                    "📊 Schema v{} — {} migrations (checksum: {})",
                    rec.version,
                    rec.migration_count,
                    rec.checksum.as_deref().unwrap_or("n/a")
                );
            }
        }
        Ok(None) => {
            info!("📊 schema_version not yet recorded (migration #10 pending or fresh install)");
        }
        Err(e) => {
            warn!("⚠️ Could not read schema_version: {}", e);
        }
    }

    Ok(db)
}
