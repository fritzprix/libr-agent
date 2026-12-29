pub mod alias_migration;
#[cfg(feature = "gui")]
pub mod app_setup;
pub mod database;
pub mod database_backup;
pub mod database_error;
pub mod db_crypto;
pub mod fre4x_npx_migration;
pub mod frontend_ready;
pub mod llm_env_seed;
pub mod mcp_env_seed;
pub mod migration_verifier;
pub mod repositories;
pub mod retry_utils;
pub mod schema_version; // Schema version tracking (matches migration #10 table layout)
pub mod startup_status;
#[cfg(feature = "gui")]
pub mod windows_taskbar;

#[cfg(feature = "gui")]
use crate::session::get_session_manager;
#[cfg(feature = "gui")]
use crate::state::{set_sqlite_db_url, start_startup_timer};
use database_error::DatabaseError;
#[cfg(feature = "gui")]
use log::info;

/// Only structural failures of *this build's* schema justify quarantining the
/// DB and starting fresh. A `SchemaTooNew` failure must never quarantine:
/// the file belongs to a newer build, so renaming it and creating a new DB
/// loses the user's data (issue #2618). Startup exits with the error instead.
pub fn should_quarantine_on_init_failure(error: &DatabaseError) -> bool {
    matches!(
        error,
        DatabaseError::MigrationFailed { .. }
            | DatabaseError::MigrationModified { .. }
            | DatabaseError::CorruptedDatabase { .. }
    )
}

/// Surface a fatal database startup error where the user will actually see it.
///
/// Release Windows builds run without a console (`windows_subsystem = "windows"`)
/// and macOS/Linux desktop launches have no terminal either, so stderr alone is
/// invisible — the app would just fail to open with no message (issue #2618).
/// The native message box is blocking on purpose: startup exits right after.
#[cfg(feature = "gui")]
fn show_fatal_database_error(title: &str, guidance: &str, error: &DatabaseError) {
    log::error!("❌ {title}: {error}");
    crate::tui::restore_terminal();
    eprintln!("❌ {title}\n{guidance}\nDetails: {error}");
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(format!("{guidance}\n\nDetails: {error}"))
        .set_level(rfd::MessageLevel::Error)
        .show();
}

/// A synchronous wrapper to initialize and run the application with SQLite support.
#[cfg(feature = "gui")]
pub fn run_with_sqlite_sync(db_url: String) {
    run_with_sqlite_sync_and_visibility(db_url, true);
}

/// Startup shapes (#3853):
///
/// - `show_windows = true` (default GUI): window-first. Tauri creates the
///   configured window before the setup hook, so the function returns into
///   `crate::run_with_visibility(true)` immediately; the backend database
///   bootstrap runs at the top of `setup_app` while the frontend startup gate
///   shows live progress.
/// - `show_windows = false` (`libragent --tui`, #2761): the WebView window is
///   created invisible, so the same backend bootstrap, migrations, and event
///   loop run synchronously BEFORE window creation (no GUI window is presented
///   while the hidden WebView still answers LLM calls — the phase-1 allowance).
#[cfg(feature = "gui")]
pub fn run_with_sqlite_sync_and_visibility(db_url: String, show_windows: bool) {
    start_startup_timer();
    // Set the SQLite URL
    set_sqlite_db_url(db_url.clone());
    info!("🔄 Initializing LibrAgent with SQLite support: {db_url}");

    if show_windows {
        // Window-first GUI startup (#3853): build and run the app now. The
        // database bootstrap runs inside `setup_app` (after the window exists)
        // and publishes phases through `startup_status`.
        crate::run_with_visibility(true);
        return;
    }

    // Hidden-WebView TUI (#2761): keep the synchronous pre-window bootstrap.
    // `setup_app` skips its own init because the pre-window flag is set.
    startup_status::mark_pre_window_init_done();
    if let Err(fatal) = tauri::async_runtime::block_on(initialize_backend_database(&db_url)) {
        show_fatal_database_error(&fatal.title, &fatal.guidance, &fatal.error);
        std::process::exit(1);
    }
    // Call the main run function
    if let Some(elapsed_ms) = crate::state::startup_elapsed_ms() {
        info!(
            "⏱️ Startup metric: calling crate::run (window create) after {}ms",
            elapsed_ms
        );
    }
    crate::run_with_visibility(false);
}

/// A fatal database startup error after the quarantine + fresh-DB retry
/// strategy has been exhausted (#3853). The caller decides how to present it:
/// the native dialog + exit for the pre-window/TUI path, the in-window startup
/// gate for the window-first GUI path.
#[cfg(feature = "gui")]
pub struct FatalDatabaseStartup {
    pub title: String,
    pub guidance: String,
    pub error: DatabaseError,
}

/// Backend database bootstrap shared by both GUI startup shapes (#3853):
///
/// - Window-first GUI (`show_windows = true`): runs inside `setup_app` after
///   the Tauri window exists; `setup_app` registers a `startup_status` event
///   emitter first, so phase transitions reach the frontend gate live.
/// - Hidden-WebView TUI (`show_windows = false`): runs synchronously before
///   window creation (no emitter is registered; pull-based status only).
///
/// Preserves the #2618 strategy: non-quarantinable failures (SchemaTooNew,
/// BackupFailed, …) are fatal immediately; structural failures quarantine the
/// bad DB as `*.incompatible` and retry with a fresh DB. On success,
/// repositories and env seeding run; the `ready` phase is published by the
/// caller (`setup_app::finish_app_setup`) only after the remaining
/// DB-dependent setup completes (#3856 G1.1).
#[cfg(feature = "gui")]
pub async fn initialize_backend_database(db_url: &str) -> Result<(), Box<FatalDatabaseStartup>> {
    let backend_init_start = std::time::Instant::now();
    let session_manager = get_session_manager().expect("SessionManager not initialized");

    let quarantine_start = std::time::Instant::now();
    if let Err(err) = database::maybe_restore_quarantined_database(db_url).await {
        log::warn!(
            "⚠️ Failed to inspect quarantined DB recovery candidates: {}",
            err
        );
    }
    crate::state::log_startup_phase(
        "quarantine_inspect",
        Some(quarantine_start.elapsed().as_millis()),
    );

    // Initialize Database (now returns Result).
    // Strategy: if migration fails on an existing DB (e.g. schema mismatch from
    // an untracked legacy DB), rename it aside and retry with a fresh DB so the
    // app always starts. The old DB is preserved as *.incompatible for recovery.
    let init_db_start = std::time::Instant::now();
    let db = match database::init_database(db_url).await {
        Ok(connection) => connection,
        Err(first_err) => {
            log::error!("❌ Database init failed (attempt 1): {}", first_err);

            if !should_quarantine_on_init_failure(&first_err) {
                // Build the owned display strings first, then move the error
                // into the fatal value (DatabaseError is not Clone).
                let (title, guidance): (String, String) = match &first_err {
                    DatabaseError::SchemaTooNew { .. } => (
                        "Database is from a newer LibrAgent version".to_string(),
                        "Please update LibrAgent to a newer version to open this database. Your database file was left untouched.".to_string(),
                    ),
                    DatabaseError::BackupFailed { .. } => (
                        "Database backup failed".to_string(),
                        "Startup stopped before migrating to protect your data. Check free disk space and file permissions, then try again.".to_string(),
                    ),
                    _ => (
                        "Database init failed".to_string(),
                        "Startup stopped to avoid modifying your database.".to_string(),
                    ),
                };
                return Err(Box::new(FatalDatabaseStartup {
                    title,
                    guidance,
                    error: first_err,
                }));
            }

            // Extract the file path from the URL and try to quarantine the bad DB.
            // Re-use the same helper as init_database so there is no duplicated
            // URL-parsing logic scattered across the module.
            let db_file = database::extract_db_file_path(db_url).unwrap_or("");
            let quarantine_path = format!("{}.incompatible", db_file);
            if !db_file.is_empty() && std::path::Path::new(db_file).exists() {
                match std::fs::rename(db_file, &quarantine_path) {
                    Ok(_) => log::warn!(
                        "⚠️ Incompatible DB quarantined to: {}. Retrying with fresh DB.",
                        quarantine_path
                    ),
                    Err(e) => log::error!("❌ Could not quarantine DB file: {}", e),
                }
            }

            // Retry with fresh DB
            match database::init_database(db_url).await {
                Ok(connection) => {
                    log::warn!(
                        "✅ Fresh DB created after quarantine. Previous data preserved at: {}",
                        quarantine_path
                    );
                    connection
                }
                Err(second_err) => {
                    // Even fresh DB failed — something is very wrong (permissions, disk full, etc.)
                    return Err(Box::new(FatalDatabaseStartup {
                        title: "Database init failed even with a fresh database".to_string(),
                        guidance: format!("Check disk space and file permissions at: {db_file}"),
                        error: second_err,
                    }));
                }
            }
        }
    };
    crate::state::log_startup_phase("init_database", Some(init_db_start.elapsed().as_millis()));
    // Initialize repositories required by app setup and command handlers.
    let repos_start = std::time::Instant::now();
    repositories::init_repositories(&db).await;
    crate::state::log_startup_phase("init_repositories", Some(repos_start.elapsed().as_millis()));

    // Seed preferred LLM provider from env (demo profile / CI / first-run).
    let seed_start = std::time::Instant::now();
    llm_env_seed::seed_llm_settings_from_env().await;
    crate::state::log_startup_phase("llm_env_seed", Some(seed_start.elapsed().as_millis()));

    // MCP env seed runs later in app_setup, after default assistants exist,
    // so optional `assistant` bindings in LIBRAGENT_MCP_SEED_JSON can resolve.

    // Global MCPServerManager initialization is intentionally skipped.
    // Session-isolated MCP architecture uses MCPServiceProxyManager initialized in repositories.
    let _ = db;
    let _ = session_manager;
    info!("✅ Session-isolated MCP architecture initialized");
    crate::state::log_startup_phase(
        "backend_block_on_complete",
        Some(backend_init_start.elapsed().as_millis()),
    );

    // #3856 G1.1: repositories are up, but the DB-dependent setup (managed
    // state, HTTP host, listeners) has not run yet. The caller
    // (`app_setup::finish_app_setup`) publishes `ready` only after all of it
    // completes, so the frontend gate cannot release into uninitialized
    // managed state.
    Ok(())
}
