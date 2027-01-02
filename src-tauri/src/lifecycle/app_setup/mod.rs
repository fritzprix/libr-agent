mod assistant_skills;
mod managed_skills;
mod skills_manifest;

pub use assistant_skills::sync_assistant_bundled_skills;
pub use managed_skills::{
    classify_legacy_skill_for_managed_storage, remove_legacy_skills_dir_if_empty,
    sync_managed_system_skills_snapshot, LegacySkillMigrationAction,
};
pub use skills_manifest::{
    hash_skill_directory, load_persisted_bundled_skills_manifest,
    replace_skill_directory_atomically, write_manifest_atomically, BundledSkillsManifest,
};

use crate::agent;
use crate::logger;
use crate::models::system_settings::SystemSettings;
use crate::repositories;
use crate::repositories::SessionRepository;
use crate::services::skill_service::SYSTEM_SKILLS_DIR_NAME;
use crate::services::{DroppedFileService, InteractiveBrowserServer, SecureFileManager};
use crate::state;
use log::info;
#[cfg(target_os = "linux")]
use log::warn;
use managed_skills::spawn_managed_skills_startup_work;
use std::collections::HashSet;
use std::sync::Arc;
use tauri::{App, Emitter, Listener, Manager};

#[derive(Debug, Clone, Copy)]
struct StartupSettingsSnapshot {
    web_action_timeout: std::time::Duration,
    http_port: u16,
    http_expose: bool,
    search_index_frequency_minutes: u64,
    active_processes: u32,
    suspended_processes: u32,
}

pub struct ManagedSkillsSyncHandle(pub tauri::async_runtime::JoinHandle<()>);

async fn load_startup_settings() -> StartupSettingsSnapshot {
    use crate::state::get_settings_repository;

    let settings_repo = get_settings_repository();
    let system_settings = SystemSettings::load(settings_repo).await;

    crate::utils::keep_awake::set_user_preference(system_settings.prevent_sleep_during_agent_work);

    let advanced_settings =
        crate::models::advanced_settings::AdvancedSettings::load(settings_repo).await;

    StartupSettingsSnapshot {
        web_action_timeout: std::time::Duration::from_secs(
            system_settings.web_action_timeout_seconds,
        ),
        http_port: system_settings.http_server_port,
        http_expose: system_settings.http_server_expose,
        search_index_frequency_minutes: system_settings.search_index_frequency_minutes,
        active_processes: advanced_settings.max_concurrent_active_processes,
        suspended_processes: advanced_settings.max_suspended_processes,
    }
}

fn spawn_startup_maintenance_tasks(
    session_manager: crate::session::SessionManager,
    search_index_frequency_minutes: u64,
) {
    // Legacy-backup re-encryption (#3790, moved by #3853): re-encrypt
    // pre-SQLCipher plaintext backup copies in the background so the first
    // window is not delayed by a full backup scan. Warn-only, same contract
    // as the former in-`connect_sqlite_database` call site.
    tauri::async_runtime::spawn(async move {
        let Some(db_url) = state::get_sqlite_db_url() else {
            return;
        };
        let db_url = db_url.clone();
        let Some(db_file) = crate::lifecycle::database::extract_db_file_path(&db_url) else {
            return;
        };
        if db_file.is_empty() || db_file == ":memory:" {
            return;
        }
        let key = match crate::lifecycle::db_crypto::resolve_db_key() {
            Ok(key) => key,
            Err(err) => {
                log::warn!("⚠️ Could not resolve DB key for backup sanitization — skipping: {err}");
                return;
            }
        };
        match crate::lifecycle::database_backup::BackupManager::new(db_file)
            .sanitize_legacy_backups(&key)
            .await
        {
            Ok(count) if count > 0 => info!("🔐 Re-encrypted {count} legacy plaintext backup(s)"),
            Ok(_) => {}
            Err(err) => log::warn!("⚠️ Legacy backup sanitize skipped: {err}"),
        }
    });

    // Sweep MCP secrets pending deletes if any exist from a keychain outage (#2588).
    tauri::async_runtime::spawn(async move {
        crate::mcp::secret_fallback::sweep_pending_deletes_at_startup().await;
    });

    tauri::async_runtime::spawn(async move {
        match session_manager.cleanup_old_sessions(24, 5).await {
            Ok(count) => info!(
                "🧹 Session cleanup completed: removed {} old sessions",
                count
            ),
            Err(error) => log::error!("❌ Session cleanup failed: {}", error),
        }
    });

    // The sweep removes every labelled container absent from this instance's DB, so an
    // instance with an overridden data dir (e.g. an isolated bench instance) must not run it
    // against the Docker daemon it shares with the primary instance.
    if should_sweep_stale_containers(std::env::var_os("LIBRAGENT_DATA_DIR").as_deref()) {
        tauri::async_runtime::spawn(async move {
            let session_repo = crate::state::get_session_repository();
            let active_session_ids = match session_repo.get_all_session_ids().await {
                Ok(ids) => ids.into_iter().collect::<HashSet<_>>(),
                Err(error) => {
                    log::warn!(
                        "Failed to load sessions for Docker stale container sweep: {}",
                        error
                    );
                    return;
                }
            };

            match crate::services::WorkspaceRuntimeManager::sweep_stale_containers(
                &active_session_ids,
            )
            .await
            {
                Ok(removed) if removed.is_empty() => {
                    info!("🧹 Docker stale container sweep completed: no stale containers");
                }
                Ok(removed) => {
                    info!(
                        "🧹 Docker stale container sweep removed {} container(s): {}",
                        removed.len(),
                        removed.join(", ")
                    );
                }
                Err(error) => {
                    log::warn!("Docker stale container sweep skipped or failed: {}", error);
                }
            }
        });
    } else {
        info!("🧹 Docker stale container sweep skipped: LIBRAGENT_DATA_DIR override in effect");
    }

    // Legacy plaintext index sweep (#3783): older versions persisted the BM25
    // index to {data_dir}/message_indices/*.idx; delete those files at startup.
    match crate::search::index_storage::cleanup_legacy_indices() {
        Ok(0) => {}
        Ok(count) => info!("🧹 Removed {count} legacy plaintext search index file(s)"),
        Err(error) => log::warn!("Legacy search index cleanup failed: {error}"),
    }

    let _indexing_worker = crate::search::IndexingWorker::new(std::time::Duration::from_secs(
        search_index_frequency_minutes * 60,
    ));
    info!("✅ Background message indexing worker started");
}

/// Startup session recovery with the multi-backend guard (#2855 G1.1 / G2.1).
///
/// When another live backend already serves the same profile, recovery would
/// reset that backend's Busy/Queued sessions — mark `Skipped` and return
/// without calling `recover`. Temporary until #2856 ownership replaces this.
///
/// Two GUIs that start in the same grace window may each see the other as
/// booting and both skip, leaving prior crash residue as Busy (rare; #2856).
pub(crate) async fn run_startup_recovery<R, Fut, M>(has_other_backend: bool, recover: R, mark: M)
where
    R: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<(), String>>,
    M: FnOnce(crate::server::readiness::RecoveryState),
{
    use crate::server::readiness::RecoveryState;

    if has_other_backend {
        mark(RecoveryState::Skipped);
        return;
    }

    match recover().await {
        Ok(()) => mark(RecoveryState::Ok),
        Err(_) => mark(RecoveryState::Failed),
    }
}

/// One GUI's in-process backend hosting sequence (#2853). Steps are
/// injected so tests can pin the contract: the HTTP bind runs first;
/// recovery runs and finishes only after the bind succeeds (#2823); the
/// scheduler starts only after recovery has ended (#3210); the own-record
/// publish wait runs last and its failure fails startup.
pub(crate) async fn run_gui_host_startup<B, R, S, W>(
    bind: B,
    recovery: R,
    start_scheduler: S,
    publish_wait: W,
) -> Result<(), String>
where
    B: std::future::Future<Output = Result<u16, String>>,
    R: std::future::Future<Output = ()>,
    S: FnOnce(),
    W: std::future::Future<Output = Result<(), String>>,
{
    bind.await?;
    // #3210: the scheduler must not fire before startup recovery has settled
    // (Ok, Skipped, or Failed). A first scheduler tick that resumes a session
    // before recovery stores Paused re-reads the stale Busy status and the
    // injected message then defers forever.
    recovery.await;
    start_scheduler();
    publish_wait.await
}

fn should_sweep_stale_containers(data_dir_override: Option<&std::ffi::OsStr>) -> bool {
    data_dir_override.is_none_or(|value| value.is_empty())
}

pub fn setup_app(app: &mut App) -> Result<(), Box<dyn std::error::Error>> {
    // Window-first GUI startup (#3853, #3856 G1.1): the Tauri window already
    // exists when this hook runs, and Tauri 2 runs `setup` on the main thread
    // BEFORE the OS event loop — so a synchronous `block_on` here stalls the
    // WebView until the database bootstrap finishes and the gate can never
    // paint during heavy encryption/migration work. Register the phase
    // emitter, spawn the bootstrap plus the DB-dependent remainder on the
    // async runtime, and return immediately: the WebView mounts React and
    // paints the startup gate while the real work runs.
    let app_handle = app.handle().clone();
    if !crate::lifecycle::startup_status::pre_window_init_done() {
        crate::lifecycle::startup_status::register_emitter({
            let handle = app_handle.clone();
            move |status| {
                let _ = handle.emit("startup-phase", &status);
            }
        });

        let db_url = state::get_sqlite_db_url()
            .cloned()
            .ok_or("SQLite database URL missing at startup")?;
        tauri::async_runtime::spawn(async move {
            if let Err(fatal) = crate::lifecycle::initialize_backend_database(&db_url).await {
                log::error!(
                    "❌ Database startup failed: {} — {}",
                    fatal.title,
                    fatal.error
                );
                crate::lifecycle::startup_status::set_error(
                    fatal.title,
                    fatal.guidance,
                    fatal.error.to_string(),
                );
                // Keep the app alive on the gate's error view instead of
                // exiting: the user can read the guidance without the window
                // vanishing.
                return;
            }
            if let Err(err) = finish_app_setup(app_handle).await {
                // The former contract returned Err from the setup hook and
                // exited; inside the spawned task the fatal failure lands on
                // the gate's error view instead (G1.1).
                log::error!("❌ Startup failed after database init: {err}");
                crate::lifecycle::startup_status::set_error(
                    "Startup failed",
                    "The app could not finish starting. Check the log for details.",
                    err.to_string(),
                );
            }
        });
        return Ok(());
    }

    // Hidden-WebView TUI (#2761): the database bootstrap already ran before
    // window creation; run the remainder synchronously in the setup hook as
    // before. The `ready` phase publishes at the end of `finish_app_setup`.
    tauri::async_runtime::block_on(finish_app_setup(app_handle))
}

/// The DB-dependent remainder of the setup hook (#3856 G1.1): logger,
/// managed state, HTTP host, and frontend listeners. Runs inside
/// `setup_app` — spawned on the GUI path after `initialize_backend_database`,
/// block_on'd on the TUI path. The `ready` phase publishes only after every
/// repository and managed-state registration below has completed, so the
/// frontend gate cannot release into uninitialized state.
async fn finish_app_setup(app_handle: tauri::AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    // Setup custom file logger FIRST (before any log calls).
    // Each process writes `libragent.<pid>.log`, so rotation never touches
    // another backend's open file (#2858).
    let log_dir = app_handle.path().app_log_dir()?;
    let log_retention_days = SystemSettings::load_global().await.log_retention_days;
    logger::setup_file_logger(log_dir, log_retention_days)?;

    // Test if Rust logger is properly initialized
    log::info!("🔥 Logger initialized - testing Rust log to file");
    info!("🚀 LibrAgent initializing...");

    // The NVIDIA DMA-BUF workaround (#2964) fires long before this logger
    // exists; report it now that its info line can actually land.
    #[cfg(target_os = "linux")]
    crate::utils::platform::log_webkit_dmabuf_workaround_if_applied();

    // The #3788 path-override warnings fire in prepare_profile_runtime, before
    // this logger exists; replay them now that their lines can land in the
    // file log (#2964 pattern). The UI surfaces them via
    // `get_startup_path_warnings`.
    for warning in crate::profile::startup_override_warnings() {
        log::warn!(
            "Unsafe {} override: {} ({})",
            warning.var,
            warning.path,
            warning.reason.label()
        );
    }

    // Initialize SecureFileManager and add to managed state
    let app_data_dir = app_handle.path().app_data_dir()?;
    let global_file_dir = app_data_dir.join("global_shared");
    let file_manager = SecureFileManager::new_with_base_dir(global_file_dir);
    app_handle.manage(file_manager);
    info!("✅ SecureFileManager initialized");

    // Initialize DroppedFileService
    let dropped_file_service =
        DroppedFileService::new_with_trusted_hidden_root(app_data_dir.clone());
    app_handle.manage(dropped_file_service);
    info!("✅ DroppedFileService initialized");

    let session_manager = crate::session::get_session_manager()
        .map_err(std::io::Error::other)?
        .clone();
    let resource_dir = app_handle.path().resource_dir()?;
    // Runtime services read the resource dir from global state instead of the
    // Tauri handle (#3344).
    crate::state::init_resource_dir(resource_dir.clone());

    // Ensure default assistants are loaded from the resource directory (Fixes Correctness #2)
    let assistants_start = std::time::Instant::now();
    if let Err(e) =
        crate::services::assistant_init::ensure_default_assistants(Some(&resource_dir)).await
    {
        log::error!("❌ Failed to ensure default assistants from bundle: {}", e);
    }
    crate::state::log_startup_phase(
        "ensure_default_assistants",
        Some(assistants_start.elapsed().as_millis()),
    );

    // Seed external MCP servers from env after assistants exist so an optional
    // `assistant` field can append the server id to that assistant's mcpServerIds
    // (CI UI snapshots / #3471).
    let mcp_seed_start = std::time::Instant::now();
    {
        let db = state::get_database_connection();
        crate::lifecycle::mcp_env_seed::seed_mcp_servers_from_env(db).await;
    }
    crate::state::log_startup_phase("mcp_env_seed", Some(mcp_seed_start.elapsed().as_millis()));

    let base_data_dir = session_manager.get_base_data_dir().clone();
    let bundled_skills_start = std::time::Instant::now();
    if let Err(error) = sync_assistant_bundled_skills(&resource_dir, &base_data_dir).await {
        log::warn!("⚠️  Failed to sync assistant bundled skills: {}", error);
    } else {
        crate::services::skill_service::invalidate_skill_scan_cache();
        info!("✅ Assistant bundled skills synchronized");
    }
    crate::state::log_startup_phase(
        "sync_assistant_bundled_skills",
        Some(bundled_skills_start.elapsed().as_millis()),
    );

    let bundled_skills_dir = resource_dir.join("bundled_skills");
    let system_skills_dir = base_data_dir.join(SYSTEM_SKILLS_DIR_NAME);
    let sync_handle = spawn_managed_skills_startup_work(bundled_skills_dir, system_skills_dir);
    app_handle.manage(ManagedSkillsSyncHandle(sync_handle));

    let settings_start = std::time::Instant::now();
    let startup_settings = load_startup_settings().await;
    crate::state::log_startup_phase(
        "load_startup_settings",
        Some(settings_start.elapsed().as_millis()),
    );

    // MCP HTTP endpoint is enabled via env var or --mcp CLI flag
    let mcp_enabled =
        std::env::var("LIBRAGENT_MCP_ENABLE").is_ok() || std::env::args().any(|a| a == "--mcp");
    // App chrome control (`POST /mcp/control`) — requires MCP HTTP plus explicit opt-in
    let app_control_enabled = std::env::var("LIBRAGENT_APP_CONTROL").is_ok()
        || std::env::args().any(|a| a == "--app-control");
    if app_control_enabled && !mcp_enabled {
        log::warn!(
            "LIBRAGENT_APP_CONTROL / --app-control set but MCP HTTP is off; enable --mcp or LIBRAGENT_MCP_ENABLE for /mcp/control"
        );
    }

    let browser_server = InteractiveBrowserServer::new(startup_settings.web_action_timeout);
    crate::state::init_interactive_browser_server(browser_server.clone());
    app_handle.manage(browser_server);
    info!(
        "✅ Interactive Browser Server initialized with timeout: {:?}",
        startup_settings.web_action_timeout
    );

    // Initialize Agent Session Manager with proxy manager
    // Get proxy manager directly as Arc (safe now)
    use crate::state::get_mcp_service_proxy_manager;
    let proxy_manager_arc = get_mcp_service_proxy_manager();

    // Get repositories as Arc<dyn Trait> for dependency injection
    let session_repo_arc: Arc<dyn repositories::SessionRepository> =
        Arc::new((*state::get_session_repository()).clone());
    let message_repo_arc: Arc<dyn repositories::message_repository::MessageRepository> =
        Arc::new((*state::get_message_repository()).clone());
    let pending_queue_repo_arc: Arc<dyn repositories::PendingQueueRepository> =
        Arc::new((*state::get_pending_queue_repository()).clone());
    let compact_context_repo_arc: Arc<dyn repositories::CompactContextRepository> =
        Arc::new((*state::get_compact_context_repository()).clone());

    let repositories = agent::AgentRepositories::new(session_repo_arc)
        .with_message(message_repo_arc)
        .with_pending_queue(pending_queue_repo_arc)
        .with_compact_context(compact_context_repo_arc);

    let app_event_dispatcher = agent::tauri_events::shared_event_dispatcher(&app_handle);
    let agent_session_manager = agent::AgentSessionManager::new_with_repositories(
        Arc::clone(&app_event_dispatcher),
        proxy_manager_arc,
        repositories,
        Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
    );

    // SP6: Expose the shared sessions map globally so builtin MCP tools can read
    //      per-session cancellation tokens without Tauri managed-state access.
    crate::state::init_active_sessions(agent_session_manager.active_sessions_arc());
    crate::state::init_channel_dispatch_agent(agent_session_manager.clone());

    app_handle.manage(agent_session_manager);

    {
        use crate::agent::concurrency::ConcurrencyGate;
        use crate::agent::session_bus::SessionBus;

        crate::state::init_session_bus(SessionBus::new());
        crate::state::init_concurrency_gate(ConcurrencyGate::new(
            startup_settings.active_processes,
            startup_settings.suspended_processes,
        ));

        info!(
            "✅ ConcurrencyGate initialized: active_processes={} suspended_processes={}",
            startup_settings.active_processes, startup_settings.suspended_processes,
        );
    }

    // Initialize global AppHandle and event dispatcher for event emission from builtin tools
    crate::state::init_app_handle(app_handle.clone());
    crate::state::init_event_dispatcher(app_event_dispatcher);
    info!("✅ Global AppHandle initialized for event emission");

    // Each GUI hosts its own backend (#2853). A new window starts its own
    // HTTP server, scheduler, and session recovery. It does not attach to
    // another process. HTTP bind runs first. Recovery and the scheduler
    // start only after it succeeds, so a refused or failed bind cannot leave
    // an executor running (#2823).
    let server_manager = app_handle
        .state::<agent::AgentSessionManager>()
        .inner()
        .clone_for_task();
    let recovery_manager = app_handle
        .state::<agent::AgentSessionManager>()
        .inner()
        .clone_for_task();
    let scheduler_manager = app_handle
        .state::<agent::AgentSessionManager>()
        .inner()
        .clone_for_task();
    let scheduler_app_handle = app_handle.clone();
    let http_port = startup_settings.http_port;
    let http_expose = startup_settings.http_expose;
    let search_minutes = startup_settings.search_index_frequency_minutes;
    let host_backend = run_gui_host_startup(
        async move {
            let server_manager = std::sync::Arc::new(server_manager);
            crate::server::wake_listener::install(server_manager.clone());
            match crate::server::init(
                server_manager,
                http_port,
                http_expose,
                mcp_enabled,
                app_control_enabled,
            )
            .await
            {
                Ok(actual_port) => {
                    info!(
                        "✅ HTTP Server spawned on {}:{} (mcp={} app_control={})",
                        if http_expose { "0.0.0.0" } else { "127.0.0.1" },
                        actual_port,
                        mcp_enabled,
                        app_control_enabled
                    );
                    // Start the embedded P2P endpoint after the Session API
                    // server is up (#3658). A P2P failure must not stop the
                    // app: the task only logs. On success the handle is kept
                    // in the global state for the Devices tab commands
                    // (#3660); the background tasks hold the endpoint clones
                    // either way.
                    tokio::spawn(async {
                        match crate::p2p::P2pService::start().await {
                            Ok(service) => {
                                info!("✅ P2P device endpoint started ({})", service.node_id());
                                crate::state::set_p2p_service(std::sync::Arc::new(service));
                            }
                            Err(e) => log::error!("P2P endpoint failed to start: {e:#}"),
                        }
                    });
                    Ok(actual_port)
                }
                Err(e) => {
                    let message = e.to_string();
                    log::error!(
                        "Failed to start HTTP server on port range starting from {}: {}",
                        http_port,
                        message
                    );
                    Err(message)
                }
            }
        },
        async move {
            spawn_startup_maintenance_tasks(session_manager, search_minutes);
            use crate::server::readiness::mark_recovery;

            let has_other = crate::server::backend_descriptor::profile_has_other_backend();
            if has_other {
                info!(
                    "Skipping session recovery: another live backend is on this profile (#2855; replaced by #2856)"
                );
            }
            run_startup_recovery(
                has_other,
                || async {
                    recovery_manager.recover_sessions().await.map_err(|e| {
                        log::error!("❌ Session recovery failed: {}", e);
                        e.to_string()
                    })
                },
                mark_recovery,
            )
            .await;
            // #3210: this future is awaited before the scheduler starts, so
            // recovery has settled (Ok, Skipped, or Failed) by here.
            info!("✅ Session recovery finished before scheduler start");
        },
        move || {
            let scheduler_worker = crate::scheduled::SchedulerWorker::new(
                scheduler_manager,
                crate::agent::tauri_events::shared_event_dispatcher(&scheduler_app_handle),
                std::time::Duration::from_secs(60),
            );
            scheduler_app_handle.manage(scheduler_worker);
            info!("✅ Scheduled task worker started");
        },
        async {
            tokio::task::spawn_blocking(|| {
                crate::server::backend_descriptor::wait_until_own_record_live(
                    crate::server::shared_backend::OWN_PUBLISH_TIMEOUT,
                )
            })
            .await
            .map_err(|err| format!("backend publish wait panicked: {err}"))?
        },
    );

    // Setup fails when this process never publishes a live record (bind
    // failure or timeout): a started-but-unreachable backend is never
    // reported as ready (#2823). Every GUI hosts its own backend now, so a
    // second GUI window is a normal startup, not a refusal (#2855).
    if let Err(message) = host_backend.await {
        return Err(std::io::Error::other(message).into());
    }

    info!("✅ Builtin servers initialized with SessionManager support");

    // Setup OAuth deep link handler
    let deep_link_handle = app_handle.clone();
    app_handle.listen("deep-link://new-url", move |event| {
        let url_str = event.payload();
        log::info!("Deep link received: {url_str}");

        if url_str.starts_with("libr-agent://oauth/callback") {
            log::info!("OAuth callback detected: {url_str}");
            if let Err(e) = deep_link_handle.emit("oauth-callback", url_str) {
                log::error!("Failed to emit oauth-callback event: {e}");
            }
        }
    });
    info!("✅ OAuth deep link handler registered");

    // Listen for frontend readiness
    app_handle.listen("frontend-ready", |_| {
        info!("🖥️  Frontend signaled readiness");
        crate::lifecycle::frontend_ready::mark_as_ready();
        if let Some(elapsed_ms) = crate::state::startup_elapsed_ms() {
            info!("⏱️ Startup metric: frontend ready after {}ms", elapsed_ms);
        }
    });
    info!("✅ Frontend readiness listener registered");

    // Linux-specific checks
    #[cfg(target_os = "linux")]
    {
        info!("🐧 Linux detected - running with default WebKit rendering path");
        if std::env::var("container").is_ok() || std::env::var("DISPLAY").is_err() {
            warn!("⚠️  Warning: Running in limited graphics environment");
        }
    }

    // Windows: keep minimize → taskbar behavior reliable (no orphan tray tool-window).
    crate::lifecycle::windows_taskbar::ensure_main_window_taskbar_button(&app_handle);

    // #3856 G1.1: every repository, managed state, and listener above is
    // registered — only now release the frontend gate. Publishing `ready`
    // inside `initialize_backend_database` would let the app shell mount
    // against managed state that does not exist yet.
    crate::lifecycle::startup_status::set_phase(
        crate::lifecycle::startup_status::StartupPhase::Ready,
    );
    info!("✅ LibrAgent setup completed successfully");
    Ok(())
}

#[cfg(test)]
mod gui_host_policy;

#[cfg(test)]
mod sweep_rule_tests {
    use super::should_sweep_stale_containers;
    use std::ffi::OsStr;

    #[test]
    fn sweeps_only_without_data_dir_override() {
        assert!(should_sweep_stale_containers(None));
        assert!(should_sweep_stale_containers(Some(OsStr::new(""))));
        assert!(!should_sweep_stale_containers(Some(OsStr::new(
            "/tmp/bench-instance"
        ))));
    }
}
