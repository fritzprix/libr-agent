// The `commands` tree is the GUI (Tauri) boundary. Almost every module here is
// gated behind the `gui` feature so headless `libragent-cli` builds compile without
// Tauri. Four modules stay available in non-GUI builds because core runtime
// code depends on their pure parts (shared session/tool contracts, message
// slice DTOs, workspace file helpers, dataset export logic); their Tauri
// command wrappers are individually cfg-gated inside each file.
pub mod agent_commands;
#[cfg(feature = "gui")]
pub mod assistant_crud_commands;
#[cfg(feature = "gui")]
pub mod attachments_commands;
#[cfg(feature = "gui")]
pub mod browser_commands;
pub mod dataset_commands;
#[cfg(feature = "gui")]
pub mod device_commands;
#[cfg(feature = "gui")]
pub mod download_commands;
#[cfg(feature = "gui")]
pub mod file_commands;
#[cfg(feature = "gui")]
pub mod knowledge_commands;
#[cfg(feature = "gui")]
pub mod llm_commands;
#[cfg(feature = "gui")]
pub mod log_commands;
// Pure Rust (markdown2pdf + base64, both non-optional deps); its only
// consumer `download_commands` stays gated, but the module itself must
// remain headless so `markdown_pdf_export_tests` runs in headless profiles.
pub mod markdown_pdf;
#[cfg(feature = "gui")]
pub mod mcp_commands;
#[cfg(feature = "gui")]
pub mod mcp_server_config_commands;
#[cfg(feature = "gui")]
pub mod media_assist_commands;
pub mod messages_commands;
#[cfg(feature = "gui")]
pub mod migration_commands;
#[cfg(feature = "gui")]
pub mod playbook_commands;
#[cfg(feature = "gui")]
pub mod scheduled_task_commands;
#[cfg(feature = "gui")]
pub mod session_api_key_commands;
#[cfg(feature = "gui")]
pub mod session_commands;
#[cfg(feature = "gui")]
pub mod session_export_commands;
#[cfg(feature = "gui")]
pub mod settings_commands;
#[cfg(feature = "gui")]
pub mod skill_commands;
#[cfg(feature = "gui")]
pub mod skill_management;
#[cfg(feature = "gui")]
pub mod startup_status_commands;
#[cfg(feature = "gui")]
pub mod startup_warning_commands;
#[cfg(feature = "gui")]
pub mod url_commands;
#[cfg(feature = "gui")]
pub mod voice;
pub mod workspace_commands;
