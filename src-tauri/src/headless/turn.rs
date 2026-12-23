//! Headless turn driver on a plain Tokio runtime (#3347).
//!
//! Runs one turn without a Tauri app, window, or WebView: no GTK init on
//! Linux, no `frontend-ready` handshake. The LLM call runs in the Rust
//! executor and the monitor polls session state, so nothing in a turn needs
//! the frontend. Step 5 of 7 in building `libragent-cli` without Tauri (#3333).

use crate::headless::cli::{exit_codes, HeadlessArgs};
use crate::headless::ephemeral_db::{
    resolve_headless_config, resolve_workspace_path, ResolvedHeadlessConfig,
};
use crate::headless::inspect::emit_startup_error;
use crate::headless::runner::spawn_interrupt_watcher;
use crate::headless::runtime::{cleanup_headless_run, EphemeralHeadlessRuntime};
use crate::models::chat::{Message, MessageSource};
use crate::models::workspace_isolation::{DockerWorkspaceConfig, WorkspaceIsolationMode};
use std::sync::Arc;
use std::time::Duration;

/// Run a full headless invocation on a fresh multi-thread Tokio runtime.
///
/// Shares the bootstrap ([`EphemeralHeadlessRuntime::bootstrap`]), the run
/// (`run_with_driver` + `monitor_headless_session`), and the cleanup
/// (`cleanup_headless_run`) with the test path; the turn itself is just the
/// driver injected into that shared run. Returns the process exit code.
pub fn run_headless_turn(args: HeadlessArgs) -> i32 {
    // Headless by definition, however this entry point was reached (#3519 G1.1).
    crate::headless::mark_headless();
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("error: failed to initialize headless runtime: {err}");
            return exit_codes::ERROR;
        }
    };
    runtime.block_on(run_headless_turn_async(args))
}

async fn run_headless_turn_async(args: HeadlessArgs) -> i32 {
    let profile = crate::profile::resolve_profile();
    let source_db_path = crate::profile::db_path(profile);

    // Pre-validate workspace path before booting so invalid `-C` fails fast.
    if let Err(err) = resolve_workspace_path(args.cd.as_deref()) {
        let mut stdout = std::io::stdout();
        let mut stderr = std::io::stderr();
        return emit_startup_error(&args, err, &mut stdout, &mut stderr).exit_code;
    }

    let mut runtime = match EphemeralHeadlessRuntime::bootstrap(Some(&source_db_path), &args).await
    {
        Ok(runtime) => runtime,
        Err(err) => {
            let mut stdout = std::io::stdout();
            let mut stderr = std::io::stderr();
            return emit_startup_error(&args, err, &mut stdout, &mut stderr).exit_code;
        }
    };

    // Point the data and database locations into the ephemeral TempDir so
    // this headless process is 100% isolated from the GUI, TUI, and sibling
    // headless processes. The WebView cache variables the hidden-WebView
    // driver set are gone with the WebView (#3347).
    std::env::set_var("LIBRAGENT_DATA_DIR", &runtime.env.data_dir);
    std::env::set_var("LIBRAGENT_DB_PATH", &runtime.env.db_path);

    let db_url =
        crate::utils::sqlite::format_sqlite_url(runtime.env.db_path.to_string_lossy().as_ref());
    crate::state::set_sqlite_db_url(db_url);

    // Wire the process-wide repositories to the ephemeral connection, seed the
    // default assistants into the snapshot (the GUI does the same on startup),
    // and re-resolve the run config so a profile without assistants yet still
    // picks one up before the session is created.
    if let Err(err) = async {
        let _ = crate::session::get_session_manager()
            .map_err(|e| format!("Failed to initialize SessionManager: {e}"))?;
        crate::lifecycle::repositories::init_repositories(&runtime.db).await;
        crate::lifecycle::llm_env_seed::seed_llm_settings_from_env().await;
        let _ = crate::services::assistant_init::ensure_default_assistants_hardcoded().await;
        runtime.resolved =
            resolve_headless_config(&args, &runtime.settings_repo, &runtime.assistant_repo).await?;
        if let Some(id) = args.session.as_deref() {
            // Re-apply the continued session's own configuration: re-resolution
            // above reads profile defaults, which must not replace the session.
            let existing = runtime
                .session_repo
                .get_session(id)
                .await
                .map_err(|e| format!("Failed to load session {id}: {e}"))?
                .ok_or_else(|| format!("Session not found: {id}"))?;
            EphemeralHeadlessRuntime::merge_resolved_with_session(
                &args,
                &mut runtime.resolved,
                &existing,
            )?;
        }
        Ok::<(), String>(())
    }
    .await
    {
        cleanup_headless_run(
            &runtime.session_id,
            &runtime.session_repo,
            &runtime.active_sessions,
            &runtime.db,
            &runtime.env.temp_dir,
            runtime.env.profile_db_path.as_deref(),
        )
        .await;
        let mut stdout = std::io::stdout();
        let mut stderr = std::io::stderr();
        return emit_startup_error(&args, err, &mut stdout, &mut stderr).exit_code;
    }

    // #2885: headless stdout carries only the `--output-format` document;
    // logs go to stderr and the ephemeral log file.
    let log_dir = runtime.env.data_dir.join("logs");
    let _ = crate::logger::setup_headless_file_logger(log_dir, 1);

    // Process-wide state for the turn. The hidden-WebView driver also hid a
    // window, listened for `frontend-ready`, and filled the Tauri-managed
    // `SecureFileManager`, `DroppedFileService`, browser-server, and
    // agent-manager slots plus the app handle and event dispatcher; a
    // headless turn reads none of those (#3347). The Tauri command layer is
    // the only reader of the two file services
    // (`commands/file_commands.rs`), builtin tools build their own scoped
    // instances, and the MCP side reaches the browser server through the
    // global slot (#3343).
    let proxy_manager_arc = crate::state::get_mcp_service_proxy_manager();
    let message_repo_arc: Arc<dyn crate::repositories::message_repository::MessageRepository> =
        Arc::new((*crate::state::get_message_repository()).clone());
    let pending_queue_repo_arc: Arc<dyn crate::repositories::PendingQueueRepository> =
        Arc::new((*crate::state::get_pending_queue_repository()).clone());
    let compact_context_repo_arc: Arc<dyn crate::repositories::CompactContextRepository> =
        Arc::new((*crate::state::get_compact_context_repository()).clone());

    let agent_manager = build_agent_manager(
        &runtime,
        proxy_manager_arc,
        message_repo_arc,
        pending_queue_repo_arc,
        compact_context_repo_arc,
    );

    crate::state::init_active_sessions(agent_manager.active_sessions_arc());
    crate::state::init_channel_dispatch_agent(agent_manager.clone());
    crate::state::init_session_bus(crate::agent::session_bus::SessionBus::new());
    crate::state::init_concurrency_gate(crate::agent::concurrency::ConcurrencyGate::new(4, 8));
    // Builtin browser tools read the server from the global slot (#3343).
    let browser_server = crate::services::InteractiveBrowserServer::new(Duration::from_secs(30));
    crate::state::init_interactive_browser_server(browser_server);

    let interrupt_rx = spawn_interrupt_watcher();
    let driver_args = args.clone();
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let payload = runtime
        .run_with_driver(
            &args,
            interrupt_rx,
            move |session_id, _session_repo, _active_sessions, resolved| {
                let agent_manager = agent_manager.clone();
                async move {
                    run_headless_turn_workflow(&agent_manager, &session_id, &resolved, &driver_args)
                        .await
                }
            },
            &mut stdout,
            &mut stderr,
        )
        .await;

    // `run_with_driver` already wrote the final output, ran the write-back,
    // and tore the run down (session row, database, ephemeral directory with
    // the yielding retry). The hidden-WebView driver's second removal pass
    // existed only for handles the WebView released late (#3347), so it is
    // gone with the WebView.
    payload.exit_code
}

/// Build the agent manager for the headless path on the runtime's own
/// session repository and session map, so the manager, the monitor, and the
/// driver share one source of truth for the ephemeral session.
fn build_agent_manager(
    runtime: &EphemeralHeadlessRuntime,
    proxy_manager: Arc<crate::mcp::MCPServiceProxyManager>,
    message: Arc<dyn crate::repositories::message_repository::MessageRepository>,
    pending_queue: Arc<dyn crate::repositories::PendingQueueRepository>,
    compact_context: Arc<dyn crate::repositories::CompactContextRepository>,
) -> crate::agent::AgentSessionManager {
    let repositories = crate::agent::AgentRepositories::new(runtime.session_repo.clone())
        .with_message(message)
        .with_pending_queue(pending_queue)
        .with_compact_context(compact_context);
    crate::agent::AgentSessionManager::new_with_repositories(
        Arc::new(NoOpEventDispatcher),
        proxy_manager,
        repositories,
        runtime.active_sessions.clone(),
    )
}

/// A headless turn has no frontend to notify: the monitor reads session
/// state, not events (#3347). The completion-cancel side effect stays —
/// cancelling the Rust executor's in-flight call is not a frontend concern.
struct NoOpEventDispatcher;

impl crate::agent::events::AgentEventDispatcher for NoOpEventDispatcher {
    fn emit_agent_event(&self, _event: crate::agent::events::AgentEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_compact_state(
        &self,
        _event: crate::agent::llm::types::CompactStateEvent,
    ) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        request: crate::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        // Mirrors the Tauri dispatcher's executor half (`agent/tauri_events.rs`):
        // the in-flight call must stop even though no event reaches a frontend.
        crate::agent::llm::rust_executor::cancel(&request.session_id);
        Ok(())
    }
}

/// Turn driver injected into the shared `run_with_driver` run.
///
/// Creates the session in the agent manager and starts the workflow. The
/// hidden-WebView driver first waited for the frontend's `frontend-ready`
/// emit; a plain-runtime turn sends the prompt immediately (#3347).
/// Returning `Err` marks the session `Error`; the shared monitor in
/// `run_with_driver` then emits the final payload and tears everything down.
async fn run_headless_turn_workflow(
    agent_manager: &crate::agent::AgentSessionManager,
    session_id: &str,
    resolved: &ResolvedHeadlessConfig,
    args: &HeadlessArgs,
) -> Result<(), String> {
    if let Ok(sm) = crate::session::get_session_manager() {
        let _ = sm
            .register_session_override(session_id, resolved.workspace_path.clone())
            .await;
    }

    if args.session.is_some() {
        // Continue the persisted session (#2859): resume loads its metadata,
        // MCP bindings, and compact context from the snapshot instead of
        // re-creating the row, which would reset name/lineage/created_at.
        agent_manager.resume_session(session_id).await?;
    } else {
        agent_manager
            .create_session_with_repo(
                agent_manager.repositories().session.clone(),
                session_id.to_string(),
                None,
                Some(resolved.model.clone()),
                Some(resolved.provider.clone()),
                resolved.agent_config.clone(),
                args.isolation,
                // #3769 (item 1): a new Docker session needs the default
                // managed config; `None` would fail with `MissingDockerConfig`
                // when the runtime manager creates the container.
                (args.isolation == WorkspaceIsolationMode::Docker)
                    .then(|| DockerWorkspaceConfig::default().with_default_image()),
            )
            .await?;
    }

    // Per-run LLM limits (#3342): session-scoped overrides reach every request
    // of this run without touching the assistant config or the profile
    // settings rows. Both setters are no-ops when the flag is absent.
    agent_manager
        .set_max_input_context_override(session_id, args.context_window)
        .await?;
    agent_manager
        .set_max_output_tokens_override(session_id, args.max_output_tokens)
        .await?;

    let _ = crate::agent::session_manager::execution_mode::set_execution_mode(
        agent_manager,
        session_id,
        resolved.execution_mode,
    )
    .await;

    let user_message = Message::new_user_message(
        session_id.to_string(),
        args.prompt.clone(),
        Some(MessageSource::Ui),
        resolved.assistant_id.clone(),
    );

    agent_manager
        .start_workflow(session_id.to_string(), user_message)
        .await
}
