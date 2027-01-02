#[cfg(feature = "gui")]
use log::{error, info, warn};
#[cfg(feature = "gui")]
use tauri::Manager;

#[cfg(feature = "gui")]
use crate::services::InteractiveBrowserServer;

pub mod agent; // pub for integration tests (cancel_logic.rs)
pub mod bootstrap; // shared entry-point bootstrap (dotenv, profile, dirs, descriptors)
pub mod browser_extension_bridge;
pub mod browser_sidecar;
pub mod build_provenance;
pub mod commands; // Make public for integration tests. Submodule gating lives in commands/mod.rs: only the pure-contract modules stay compiled without the `gui` feature.
mod config;
mod db_schema_validator; // Schema validation for database integrity
#[cfg(feature = "gui")]
pub mod e2e_picker; // File-dialog test hook armed by the debug E2E control plane (#2903)
#[cfg(feature = "gui")]
pub mod e2e_ui_bridge; // Frontend↔control-plane bridge for UI automation (#2902)
pub mod entity; // SeaORM entity definitions
pub mod execution_mode;
pub mod headless;
pub mod lifecycle; // New lifecycle module
mod logger; // Custom file logger
pub mod mcp; // Make public for integration tests
pub mod media_assist;
pub mod models;
pub mod p2p; // Embedded iroh P2P transport for device pairing (#3658)
pub mod profile; // prod | dev | demo runtime profile (data dir + DB)
pub mod repositories; // Make public for integration tests
pub mod scheduled; // Cron-backed scheduled task background worker (public for integration tests)
pub mod search; // public for integration tests (#3791 privacy/isolation suite)
pub mod server;
pub mod services;
pub mod session;
pub mod session_export;
pub mod session_isolation;
pub mod state; // public for integration tests (#3791 privacy/isolation suite)
#[cfg(feature = "gui")]
pub mod tui; // `libragent --tui` entry and terminal set-up/restore (#2761)
pub mod utils;
// Always compiled: the pure parts (wire-prefix constants, language resolution)
// are shared with the headless media-assist fallback (#3890 FR-8). The
// cpal/tinyasr submodules stay gui-gated inside `voice/mod.rs`.
pub mod voice;

// Re-export migration for use in MCP modules
pub use migration;

// Re-export SecureFileManager for integration tests
pub use services::SecureFileManager;

#[cfg(feature = "gui")]
use commands::agent_commands::{
    agent_add_attachment, agent_append_tool_messages, agent_call_builtin_tool,
    agent_cancel_pending_prompt, agent_cancel_user_prompt, agent_cancel_workflow,
    agent_clear_all_sessions, agent_count_sessions, agent_create_session,
    agent_create_session_with_initial_message, agent_delete_attachment, agent_delete_session,
    agent_delete_session_only, agent_edit_user_message, agent_execute_command,
    agent_execute_ui_tauri_action, agent_factory_reset, agent_fork_session, agent_get_all_sessions,
    agent_get_available_tools, agent_get_child_session_ids, agent_get_child_sessions,
    agent_get_compact_context, agent_get_descendant_session_ids, agent_get_pending_approval_counts,
    agent_get_pending_queue, agent_get_service_contexts, agent_get_session, agent_get_tools,
    agent_get_user_prompt, agent_handle_compact_error, agent_handle_compact_response,
    agent_handle_llm_error, agent_handle_llm_response, agent_handle_tool_result,
    agent_init_session_with_messages, agent_inject_channel_message,
    agent_inject_channel_message_auto, agent_inject_messages, agent_list_attention_sessions,
    agent_list_plugin_commands, agent_list_sessions, agent_mark_session_viewed, agent_open_session,
    agent_pause_workflow, agent_regenerate_last_turn, agent_report_llm_streaming_issue,
    agent_reset_session_tool_override, agent_respond_channel_permission,
    agent_respond_tool_approval, agent_resume_session, agent_resume_workflow, agent_send_message,
    agent_set_execution_mode, agent_set_pending_prompt_tier, agent_submit_user_prompt,
    agent_terminate_workflow, agent_toggle_session_bookmark, agent_update_session_config,
    agent_update_session_name,
};
#[cfg(feature = "gui")]
use commands::assistant_crud_commands::{
    batch_upsert_assistants, create_assistant, delete_assistant, get_assistant,
    list_assistant_summaries, list_assistants, search_assistants, update_assistant,
};
#[cfg(feature = "gui")]
use commands::attachments_commands::delete_attachments;
#[cfg(feature = "gui")]
use commands::browser_commands::*;
#[cfg(feature = "gui")]
use commands::dataset_commands::export_dataset;
#[cfg(feature = "gui")]
use commands::device_commands::{
    apply_peer_model_settings, generate_pairing_ticket, get_custom_relay_url, get_lan_only,
    list_devices, preview_peer_model_settings, redeem_pairing_ticket, revoke_device,
    set_custom_relay_url, set_lan_only, update_device_permissions,
};
#[cfg(feature = "gui")]
use commands::download_commands::{
    download_binary_file, download_media_file, download_text_file, download_text_pdf,
    download_workspace_file, export_and_download_zip,
};
#[cfg(feature = "gui")]
use commands::file_commands::{
    check_dropped_path_type, read_dropped_file, register_dropped_files, workspace_write_file,
    write_file,
};
#[cfg(feature = "gui")]
use commands::knowledge_commands::{
    delete_global_knowledge, get_global_knowledge_detail, get_global_knowledge_graph,
    list_global_knowledge,
};
#[cfg(feature = "gui")]
use commands::llm_commands::list_llm_models;
#[cfg(feature = "gui")]
use commands::log_commands::{
    backup_current_log, clear_current_log, get_launch_log_level, list_log_files, log_batch,
    log_debug, log_error_from_frontend, log_info, log_trace, log_warn,
};
#[cfg(feature = "gui")]
use commands::mcp_commands::{
    cancel_oauth_flow, get_oauth_token, has_oauth_token, is_oauth_flow_active,
    list_available_builtin_server_definitions, list_builtin_servers,
    list_builtin_servers_with_metadata, list_builtin_tools, probe_mcp_server,
    retry_session_mcp_server, revoke_oauth_token, start_oauth_flow, take_oauth_flow_last_outcome,
    validate_tool_schema,
};
#[cfg(feature = "gui")]
use commands::mcp_server_config_commands::{
    create_mcp_server_config, delete_mcp_server_config, list_mcp_server_configs,
    list_mcp_server_presets, update_mcp_server_config,
};
#[cfg(feature = "gui")]
use commands::media_assist_commands::{media_assist_plugin_status, media_assist_run_plugin};
#[cfg(feature = "gui")]
use commands::messages_commands::{
    messages_delete, messages_delete_all_for_session, messages_get_messages_before,
    messages_get_page, messages_search, messages_upsert, messages_upsert_many,
};
#[cfg(feature = "gui")]
use commands::migration_commands::{
    export_migration, export_org_bundle, import_migration, import_org_bundle, inspect_migration,
    inspect_org_bundle, reverify_mcp_servers,
};
#[cfg(feature = "gui")]
use commands::playbook_commands::{
    create_playbook, delete_playbook, get_playbook, list_playbooks, toggle_playbook_bookmark,
    update_playbook,
};
#[cfg(feature = "gui")]
use commands::scheduled_task_commands::{
    cancel_session_scheduled_task, create_scheduled_task, delete_scheduled_task,
    get_scheduled_task, list_scheduled_tasks, list_session_scheduled_tasks, toggle_scheduled_task,
    toggle_session_scheduled_task, update_scheduled_task,
};
#[cfg(feature = "gui")]
use commands::session_api_key_commands::{
    approve_session_api_pairing, get_pending_session_api_pairing, list_session_api_keys,
    reject_session_api_pairing, revoke_session_api_key,
};
#[cfg(feature = "gui")]
use commands::session_commands::remove_session;
#[cfg(feature = "gui")]
use commands::session_export_commands::export_session_file;
#[cfg(feature = "gui")]
use commands::settings_commands::{
    delete_setting, get_advanced_settings, get_display_settings, get_experimental_settings,
    get_setting, get_system_settings, list_settings, set_setting, update_settings,
};
#[cfg(feature = "gui")]
use commands::skill_commands::{
    get_aggregated_skills, get_default_skills_directory, get_managed_skills_overview,
    get_skill_content, open_skills_directory_in_explorer, scan_skills_directory,
};
#[cfg(feature = "gui")]
use commands::skill_management::{
    check_plugin_source_updates, copy_global_to_assistant, delete_assistant_skill,
    delete_plugin_source, delete_user_skill, import_assistant_skills, import_user_skills,
    install_github_skills, install_session_plugin, list_plugin_sources, list_session_plugins,
    preview_github_skill_install, preview_session_plugin_install, preview_user_skill_import,
    reset_assistant_skills, reset_user_skills, resolve_plugin_target, set_plugin_source_enabled,
};
#[cfg(feature = "gui")]
use commands::startup_status_commands::get_startup_status;
#[cfg(feature = "gui")]
use commands::startup_warning_commands::get_startup_path_warnings;
#[cfg(feature = "gui")]
use commands::url_commands::{open_external_url, open_path_with_default_app};
#[cfg(feature = "gui")]
use commands::voice::{
    voice_cancel, voice_delete_pack, voice_download_pack, voice_finish_listening,
    voice_list_input_devices, voice_list_packs, voice_list_tts_voices, voice_record_clip,
    voice_stop_recording, voice_test_mic, voice_test_tts,
};
#[cfg(feature = "gui")]
use commands::workspace_commands::{
    cancel_workspace_override, check_docker_health, docker_desktop_launch_supported,
    get_app_data_dir, get_app_logs_dir, get_update_install_capability, get_workspace_dir,
    get_workspace_override, greet, list_workspace_file_paths, list_workspace_file_paths_for_path,
    list_workspace_files, open_workspace_file_with_default_app, open_workspace_in_explorer,
    open_workspace_in_terminal, probe_runtime_binaries, read_local_file_as_base64,
    read_workspace_file_content, restart_app, set_workspace_override, start_docker_desktop,
};

// Re-export state management functions
pub use state::{
    get_active_sessions, get_assistant_repository, get_attachments_repository,
    get_compact_context_repository, get_concurrency_gate, get_database_connection,
    get_knowledge_repository, get_mcp_server_repository, get_mcp_service_proxy_manager,
    get_message_repository, get_planning_repository, get_playbook_repository,
    get_scheduled_task_repository, get_session_bus, get_session_repository, get_sqlite_db_url,
    init_active_sessions, init_concurrency_gate, init_session_bus, reset_state,
    set_assistant_repository, set_attachments_repository, set_compact_context_repository,
    set_database_connection, set_knowledge_repository, set_mcp_server_repository,
    set_mcp_service_proxy_manager, set_message_repository, set_pending_queue_repository,
    set_planning_repository, set_playbook_repository, set_scheduled_task_repository,
    set_session_repository, set_settings_repository, set_sqlite_db_url, try_get_active_sessions,
    try_get_compact_context_repository, try_get_message_repository,
    try_get_pending_queue_repository, try_get_session_bus, try_get_session_repository,
    try_get_settings_repository,
};

/// A synchronous wrapper to initialize and run the application with SQLite support.
///
/// This function sets up a Tokio runtime to perform async initialization of the
/// `MCPServerManager` with a SQLite database, then calls the main `run` function.
///
/// # Arguments
/// * `db_url` - The connection URL for the SQLite database.
#[cfg(feature = "gui")]
pub fn run_with_sqlite_sync(db_url: String) {
    lifecycle::run_with_sqlite_sync(db_url);
}

/// Disable WebView browser-reload shortcuts (F5 / Ctrl+R / Ctrl+Shift+R).
///
/// On Windows WebView2, F5 is handled as a browser accelerator before page JS
/// can `preventDefault`, so we also turn off accelerator keys via the plugin's
/// platform options.
#[cfg(feature = "gui")]
fn prevent_browser_reload_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    use tauri_plugin_prevent_default::Flags;

    let builder = tauri_plugin_prevent_default::Builder::new().with_flags(Flags::RELOAD);

    #[cfg(windows)]
    let builder = builder.platform(
        tauri_plugin_prevent_default::PlatformOptions::new().browser_accelerator_keys(false),
    );

    builder.build()
}

/// Generate the Tauri application context once in the library crate so macOS
/// `embed_info_plist_bytes` does not emit duplicate `_EMBED_INFO_PLIST` symbols.
#[cfg(feature = "gui")]
pub(crate) fn create_tauri_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

/// Attach shared plugins and invoke handlers to a Tauri builder.
#[cfg(feature = "gui")]
pub(crate) fn configure_tauri_builder(
    builder: tauri::Builder<tauri::Wry>,
) -> tauri::Builder<tauri::Wry> {
    builder
        .plugin(tauri_plugin_http::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(prevent_browser_reload_plugin())
        .invoke_handler(tauri::generate_handler![
            greet,
            restart_app,
            list_workspace_files,
            probe_mcp_server,
            retry_session_mcp_server,
            validate_tool_schema,
            list_builtin_servers,
            list_builtin_tools,
            list_builtin_servers_with_metadata,
            list_available_builtin_server_definitions,
            // Download commands
            download_media_file,
            download_text_file,
            download_binary_file,
            download_text_pdf,
            download_workspace_file,
            crate::e2e_picker::e2e_take_picker_override,
            crate::e2e_ui_bridge::e2e_ui_enabled,
            crate::e2e_ui_bridge::e2e_take_invoke_failure,
            crate::e2e_ui_bridge::e2e_take_invoke_response,
            crate::e2e_ui_bridge::e2e_take_invoke_delay,
            crate::e2e_ui_bridge::e2e_ui_report,
            crate::e2e_ui_bridge::e2e_ui_report_dialog,
            export_and_download_zip,
            // Session management commands (still needed for workspace isolation)
            remove_session,
            export_dataset,
            export_session_file,
            delete_attachments,
            get_app_data_dir,
            get_app_logs_dir,
            get_update_install_capability,
            media_assist_plugin_status,
            media_assist_run_plugin,
            // Voice conversation (#3890)
            voice_list_packs,
            voice_download_pack,
            voice_delete_pack,
            voice_list_input_devices,
            voice_list_tts_voices,
            voice_test_tts,
            voice_test_mic,
            voice_record_clip,
            voice_stop_recording,
            voice_finish_listening,
            voice_cancel,
            backup_current_log,
            clear_current_log,
            list_log_files,
            get_launch_log_level,
            log_trace,
            log_debug,
            log_info,
            log_warn,
            log_error_from_frontend,
            log_batch,
            register_dropped_files,
            check_dropped_path_type,
            read_dropped_file,
            write_file,
            workspace_write_file,
            list_global_knowledge,
            get_global_knowledge_detail,
            get_global_knowledge_graph,
            delete_global_knowledge,
            open_external_url,
            open_path_with_default_app,
            open_workspace_file_with_default_app,
            read_workspace_file_content,
            open_workspace_in_explorer,
            open_workspace_in_terminal,
            get_workspace_override,
            set_workspace_override,
            cancel_workspace_override,
            get_workspace_dir,
            read_local_file_as_base64,
            start_docker_desktop,
            docker_desktop_launch_supported,
            check_docker_health,
            probe_runtime_binaries,
            // Interactive Browser commands
            create_browser_session,
            close_browser_session,
            list_browser_sessions,
            navigate_to_url,
            execute_script,
            navigate_back,
            navigate_forward,
            clear_agent_browser_data,
            get_extension_bridge_status,
            // OAuth 2.1 Authentication commands
            has_oauth_token,
            get_oauth_token,
            revoke_oauth_token,
            cancel_oauth_flow,
            is_oauth_flow_active,
            take_oauth_flow_last_outcome,
            start_oauth_flow,
            // Message management commands
            messages_get_page,
            messages_get_messages_before,
            messages_upsert_many,
            messages_upsert,
            messages_delete,
            messages_delete_all_for_session,
            messages_search,
            // Agent workflow commands
            agent_create_session,
            agent_resume_session,
            agent_open_session,
            agent_init_session_with_messages,
            agent_send_message,
            agent_execute_ui_tauri_action,
            agent_handle_llm_response,
            agent_handle_llm_error,
            agent_report_llm_streaming_issue,
            agent_handle_tool_result,
            agent_get_session,
            agent_get_tools,
            agent_get_all_sessions,
            agent_list_sessions,
            agent_count_sessions,
            agent_list_attention_sessions,
            agent_list_plugin_commands,
            agent_delete_session,
            agent_delete_session_only,
            agent_fork_session,
            agent_execute_command,
            agent_get_available_tools,
            agent_get_child_session_ids,
            agent_get_child_sessions,
            agent_get_descendant_session_ids,
            agent_pause_workflow,
            agent_resume_workflow,
            agent_regenerate_last_turn,
            agent_edit_user_message,
            agent_terminate_workflow,
            agent_cancel_workflow,
            agent_call_builtin_tool,
            agent_add_attachment,
            agent_delete_attachment,
            agent_get_service_contexts,
            agent_inject_messages,
            agent_append_tool_messages,
            agent_get_pending_queue,
            agent_cancel_pending_prompt,
            agent_set_pending_prompt_tier,
            agent_inject_channel_message,
            agent_inject_channel_message_auto,
            agent_respond_channel_permission,
            agent_submit_user_prompt,
            agent_cancel_user_prompt,
            agent_get_user_prompt,
            agent_clear_all_sessions,
            agent_factory_reset,
            agent_update_session_config,
            agent_create_session_with_initial_message,
            agent_toggle_session_bookmark,
            agent_update_session_name,
            agent_mark_session_viewed,
            agent_set_execution_mode,
            agent_reset_session_tool_override,
            agent_respond_tool_approval,
            agent_get_pending_approval_counts,
            agent_get_compact_context,
            agent_handle_compact_response,
            agent_handle_compact_error,
            // CRUD Commands
            create_assistant,
            update_assistant,
            delete_assistant,
            list_assistants,
            list_assistant_summaries,
            get_assistant,
            search_assistants,
            batch_upsert_assistants,
            create_mcp_server_config,
            update_mcp_server_config,
            delete_mcp_server_config,
            list_mcp_server_configs,
            list_mcp_server_presets,
            create_playbook,
            update_playbook,
            delete_playbook,
            get_playbook,
            list_playbooks,
            toggle_playbook_bookmark,
            create_scheduled_task,
            list_scheduled_tasks,
            get_scheduled_task,
            update_scheduled_task,
            toggle_scheduled_task,
            delete_scheduled_task,
            list_session_scheduled_tasks,
            toggle_session_scheduled_task,
            cancel_session_scheduled_task,
            set_setting,
            update_settings,
            get_setting,
            delete_setting,
            list_settings,
            get_advanced_settings,
            get_display_settings,
            get_experimental_settings,
            get_system_settings,
            list_llm_models,
            get_pending_session_api_pairing,
            approve_session_api_pairing,
            reject_session_api_pairing,
            list_session_api_keys,
            revoke_session_api_key,
            get_startup_status,
            get_startup_path_warnings,
            generate_pairing_ticket,
            redeem_pairing_ticket,
            list_devices,
            update_device_permissions,
            revoke_device,
            get_custom_relay_url,
            set_custom_relay_url,
            get_lan_only,
            set_lan_only,
            preview_peer_model_settings,
            apply_peer_model_settings,
            export_migration,
            import_migration,
            inspect_migration,
            reverify_mcp_servers,
            export_org_bundle,
            import_org_bundle,
            inspect_org_bundle,
            scan_skills_directory,
            get_default_skills_directory,
            open_skills_directory_in_explorer,
            get_aggregated_skills,
            get_managed_skills_overview,
            get_skill_content,
            list_workspace_file_paths,
            list_workspace_file_paths_for_path,
            copy_global_to_assistant,
            delete_assistant_skill,
            import_assistant_skills,
            preview_user_skill_import,
            import_user_skills,
            preview_github_skill_install,
            install_github_skills,
            list_plugin_sources,
            delete_plugin_source,
            preview_session_plugin_install,
            install_session_plugin,
            list_session_plugins,
            set_plugin_source_enabled,
            check_plugin_source_updates,
            resolve_plugin_target,
            delete_user_skill,
            reset_user_skills,
            reset_assistant_skills,
        ])
}

/// Configures and runs the main Tauri application.
///
/// This function is the entry point for the application GUI. It sets up:
/// - A custom panic handler for robust error logging.
/// - The Tauri application builder with all necessary plugins (dialog, logging, opener).
/// - The full list of invoke handlers (Tauri commands) available to the frontend.
/// - A setup hook to initialize managed state like `SecureFileManager` and `InteractiveBrowserServer`.
/// - Linux-specific environment variables and checks for WebKit compatibility
///   (e.g. the NVIDIA DMA-BUF renderer workaround, #2964, applied before the
///   WebView exists and reported once the logger is up).
/// - Graceful error handling for panics that may occur during application startup.
#[cfg(feature = "gui")]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    run_with_visibility(true);
}

/// Run the application; `show_windows = false` creates the WebView windows
/// invisible. That is the `libragent --tui` form (#2761): no GUI window is
/// presented, while the hidden WebView keeps answering LLM calls (the
/// phase-1 allowance) exactly like the GUI and `libragent-cli` paths do.
#[cfg(feature = "gui")]
fn run_with_visibility(show_windows: bool) {
    // Set up custom panic handler for better error reporting. It chains the
    // previous hook, which in TUI mode restores the terminal.
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        error!("🚨 PANIC: {panic_info}");
        if let Some(location) = panic_info.location() {
            error!(
                "  Location: {}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            );
        }

        // Attempt graceful shutdown
        error!("🔄 Attempting graceful shutdown...");
        previous_hook(panic_info);
    }));

    // WebKitGTK's DMA-BUF renderer hangs on the NVIDIA proprietary driver
    // (#2964). Must run before any WebView is created, so this is here rather
    // than in the setup hook; covers both the GUI and the hidden-WebView TUI.
    #[cfg(target_os = "linux")]
    utils::platform::apply_webkit_dmabuf_workaround();

    // Configure Tauri builder with error handling
    let result = std::panic::catch_unwind(|| {
        let builder = tauri::Builder::default();
        // Dev-only MCP bridge; never ship it in release (default bind is 0.0.0.0).
        #[cfg(debug_assertions)]
        let builder = builder.plugin(tauri_plugin_mcp_bridge::init_with_config(
            tauri_plugin_mcp_bridge::Config::localhost_only(),
        ));
        configure_tauri_builder(builder)
            .setup(lifecycle::app_setup::setup_app)
            .on_window_event(|window, event| {
                // Re-assert taskbar membership around minimize/focus changes on Windows.
                // Native minimize can transiently drop the shell taskbar button when a
                // tray host / tool-window style is also present in the process.
                #[cfg(windows)]
                {
                    use tauri::WindowEvent;
                    if window.label() != "main" {
                        return;
                    }
                    let minimized = window.is_minimized().unwrap_or(false);
                    let should_ensure = minimized
                        || matches!(
                            event,
                            WindowEvent::Focused(true) | WindowEvent::ScaleFactorChanged { .. }
                        );
                    if should_ensure {
                        // Style-only: re-applying the icon here flickers the
                        // taskbar button on cold-start Focused(true).
                        lifecycle::windows_taskbar::ensure_main_window_taskbar_button_with_mode(
                            window.app_handle(),
                            lifecycle::windows_taskbar::TaskbarEnsureMode::StyleOnly,
                        );
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = (window, event);
                }
            })
            .build({
                let mut context = create_tauri_context();
                if !show_windows {
                    // Keep a WebView HWND that page JS will actually run in.
                    // On Windows, `visible=false` from creation often leaves
                    // WebView2 without a document (#2784): no `frontend-ready`,
                    // no LLM listener. Use an off-screen 1x1 window instead —
                    // skip_taskbar + no focus so it is not a user-facing GUI.
                    for window_config in &mut context.config_mut().app.windows {
                        #[cfg(windows)]
                        {
                            window_config.visible = true;
                            window_config.width = 1.0;
                            window_config.height = 1.0;
                            window_config.x = Some(-32_000.0);
                            window_config.y = Some(-32_000.0);
                        }
                        #[cfg(not(windows))]
                        {
                            window_config.visible = false;
                        }
                        window_config.skip_taskbar = true;
                        window_config.focus = false;
                    }
                }
                context
            })
            .expect("error while building tauri application")
            .run(|app_handle, event| {
                if let tauri::RunEvent::Exit = event {
                    crate::tui::restore_terminal();
                    crate::server::backend_descriptor::unpublish();
                    crate::utils::keep_awake::shutdown();
                    let app_handle_clone = app_handle.clone();
                    tauri::async_runtime::block_on(async move {
                        if let Some(browser_server) =
                            app_handle_clone.try_state::<InteractiveBrowserServer>()
                        {
                            info!("🚀 App exit detected - initiating explicit browser session cleanup...");
                            if let Err(e) = browser_server.close_all_sessions().await {
                                error!("❌ Failed to cleanup browser sessions on exit: {e}");
                            } else {
                                info!("✅ All browser sessions cleaned up successfully");
                            }
                        }
                        // #3113: persistent shells outlive their WorkspaceServer,
                        // so app exit must sweep every retained shell manager —
                        // each shell and its whole process tree — or background
                        // jobs keep running after the app closes.
                        let shell_managers = crate::mcp::builtin::workspace::workspace_server::retained::all_shell_managers();
                        if !shell_managers.is_empty() {
                            info!(
                                "🚀 App exit detected - cleaning up {} retained persistent shell manager(s)...",
                                shell_managers.len()
                            );
                            for manager in shell_managers {
                                if let Err(e) = manager.cleanup_all().await {
                                    error!("❌ Failed to cleanup persistent shells on exit: {e}");
                                }
                            }
                        }
                    });
                }
            })
    });

    // Handle the result of the application run, exiting with an error code on panic
    match result {
        Ok(_) => {
            info!("✅ Application terminated normally");
        }
        Err(panic_payload) => {
            error!("❌ Application panicked during startup");
            if let Some(panic_str) = panic_payload.downcast_ref::<&str>() {
                error!("   Panic message: {panic_str}");
            } else if let Some(panic_string) = panic_payload.downcast_ref::<String>() {
                error!("   Panic message: {panic_string}");
            }

            warn!("💡 Troubleshooting suggestions:");
            warn!("   1. Check WebKit/GTK installation: sudo apt install libwebkit2gtk-4.1-dev");
            warn!("   2. Update graphics drivers");
            warn!("   3. Run in a desktop environment with proper display");

            std::process::exit(1);
        }
    }
}
