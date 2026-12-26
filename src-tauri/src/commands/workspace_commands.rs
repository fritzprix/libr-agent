#[cfg(feature = "gui")]
use crate::services::{
    WorkspaceFileContentResponse, WorkspaceFileItem, WorkspaceRuntimeManager, WorkspaceService,
};
use crate::session::get_session_manager;
/// Workspace-related Tauri commands
///
/// This module contains commands for workspace and application directory management,
/// including file listing, data directories, and log directories.
use base64::{engine::general_purpose, Engine as _};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// A simple command to test the frontend-backend connection.
#[cfg(feature = "gui")]
#[tauri::command]
pub fn greet(name: &str) -> String {
    format!("Hello, {name}! You've been greeted from Rust!")
}

/// Restarts the application process.
#[cfg(feature = "gui")]
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Err(
            "In development mode, process restart is not supported. Use reload or restart `tauri dev`."
                .to_string(),
        );
    }

    // An environment-injected Session API key does not survive the restart (only its hash
    // is kept), so a caller holding it would get 401 afterwards. The default local key
    // file does survive, so only the injected case blocks a restart (#3786).
    if crate::server::api_key::is_env_injected() {
        return Err(
            "Restarting is disabled while a Session API key is injected: the restarted app would fall back to its local key file and the injected key would stop working. Quit and relaunch it with the key."
                .to_string(),
        );
    }

    app.restart();
}

/// Lists files and directories in the current session's workspace.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn list_workspace_files(
    path: Option<String>,
    session_id: Option<String>,
) -> Result<Vec<WorkspaceFileItem>, String> {
    WorkspaceService::list_files(path, session_id).await
}

/// Gets the application's base data directory.
#[cfg_attr(feature = "gui", tauri::command)]
pub async fn get_app_data_dir() -> Result<String, String> {
    let path = get_session_manager()?.get_base_data_dir();
    Ok(path.to_string_lossy().to_string())
}

/// Gets the application's log directory path.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn get_app_logs_dir() -> Result<String, String> {
    let path = get_session_manager()?.get_logs_dir();
    Ok(path.to_string_lossy().to_string())
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstallCapability {
    pub supported: bool,
    pub current_executable: String,
    pub package_type: String,
    pub reason: Option<String>,
}

/// Returns whether this installation can perform an in-app update install.
///
/// On Linux, Tauri's updater is only practical for writable AppImage installs.
/// System package installs (`.deb`/`.rpm`) typically live under root-owned paths
/// and cannot be replaced by an unprivileged desktop process.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn get_update_install_capability() -> Result<UpdateInstallCapability, String> {
    let current_executable = std::env::current_exe()
        .map_err(|err| format!("Failed to resolve current executable: {err}"))?;
    let current_executable = current_executable.to_string_lossy().to_string();

    #[cfg(target_os = "linux")]
    {
        if let Ok(appimage_path) = std::env::var("APPIMAGE") {
            if !appimage_path.trim().is_empty() {
                return Ok(UpdateInstallCapability {
                    supported: true,
                    current_executable,
                    package_type: "appimage".to_string(),
                    reason: None,
                });
            }
        }

        Ok(UpdateInstallCapability {
            supported: false,
            current_executable: current_executable.clone(),
            package_type: "system-package".to_string(),
            reason: Some(format!(
                "This Linux installation appears to be a system package at `{}`. In-app updates are only supported for AppImage installs; please update with your package manager or download the latest release manually.",
                current_executable
            )),
        })
    }

    #[cfg(not(target_os = "linux"))]
    {
        Ok(UpdateInstallCapability {
            supported: true,
            current_executable,
            package_type: std::env::consts::OS.to_string(),
            reason: None,
        })
    }
}

/// Opens a workspace file with the system's default application.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_workspace_file_with_default_app(
    file_path: String,
    session_id: Option<String>,
) -> Result<(), String> {
    WorkspaceService::open_file_with_default_app(file_path, session_id).await
}

/// Reads a workspace file's content for in-app preview.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn read_workspace_file_content(
    file_path: String,
    session_id: Option<String>,
) -> Result<WorkspaceFileContentResponse, String> {
    WorkspaceService::read_file_content(file_path, session_id).await
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_workspace_in_explorer(session_id: String) -> Result<(), String> {
    let session_manager = get_session_manager().map_err(|e| e.to_string())?;
    let workspace_path =
        crate::session::resolve_session_workspace_dir(session_manager, &session_id).await?;

    crate::utils::fs::open_in_file_manager(&workspace_path)
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn open_workspace_in_terminal(session_id: String) -> Result<(), String> {
    let session_manager = get_session_manager().map_err(|e| e.to_string())?;
    let workspace_path =
        crate::session::resolve_session_workspace_dir(session_manager, &session_id).await?;

    crate::utils::terminal::open_in_terminal(&workspace_path)
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn get_workspace_override(session_id: String) -> Result<Option<String>, String> {
    WorkspaceService::get_override(&session_id).await
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn set_workspace_override(
    session_id: String,
    override_path: String,
) -> Result<(), String> {
    WorkspaceService::set_override(&session_id, override_path).await
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn cancel_workspace_override(session_id: String) -> Result<(), String> {
    WorkspaceService::cancel_override(&session_id).await
}

/// Returns the absolute workspace directory path for the given session.
/// Used by the frontend to construct file:// URLs for binary file indexing.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn get_workspace_dir(session_id: String) -> Result<String, String> {
    let session_manager = get_session_manager().map_err(|e| e.to_string())?;
    let workspace_path =
        crate::session::resolve_session_workspace_dir(session_manager, &session_id).await?;
    Ok(workspace_path.to_string_lossy().to_string())
}

/// Read a workspace-scoped `file://` URL into a base64 string, enforcing both
/// workspace path containment and the global `max_file_size` bound.
pub(crate) async fn read_workspace_file_url_as_base64(
    workspace_dir: &Path,
    file_url: &str,
) -> Result<String, String> {
    let url = url::Url::parse(file_url).map_err(|e| format!("Invalid file URL format: {e}"))?;

    if url.scheme() != "file" {
        return Err(format!(
            "read_workspace_file_url_as_base64 only supports file:// URLs, got: {}",
            url.scheme()
        ));
    }

    let file_path = url
        .to_file_path()
        .map_err(|_| "URL cannot be converted to a local file path".to_string())?;

    let file_path = resolve_workspace_scoped_file_path(&file_path, workspace_dir).await?;

    let bytes = read_file_bounded(&file_path, crate::config::max_file_size()).await?;

    Ok(general_purpose::STANDARD.encode(bytes))
}

/// Reads a local file URI and returns its contents as a base64 string.
///
/// This exists for frontend multimodal request preparation because webview
/// `fetch(file://...)` is not reliable across platforms/runtime policies.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn read_local_file_as_base64(
    session_id: String,
    file_url: String,
) -> Result<String, String> {
    let session_manager = get_session_manager().map_err(|e| e.to_string())?;
    let workspace_dir =
        crate::session::resolve_session_workspace_dir(session_manager, &session_id).await?;
    read_workspace_file_url_as_base64(&workspace_dir, &file_url).await
}

/// Read a local file into memory only if its size does not exceed `max_bytes`.
///
/// Checks metadata before allocating and bounds the actual read via `take(max_bytes + 1)`
/// so a growing file or special file cannot trigger unbounded allocation (#3184).
pub(crate) async fn read_file_bounded(
    file_path: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt;

    let metadata = tokio::fs::metadata(file_path).await.map_err(|e| {
        format!(
            "Failed to read local file metadata '{}': {e}",
            file_path.display()
        )
    })?;
    if metadata.len() > max_bytes as u64 {
        return Err(format!(
            "Local file '{}' exceeds the maximum allowed size of {max_bytes} bytes",
            file_path.display()
        ));
    }

    let file = tokio::fs::File::open(file_path)
        .await
        .map_err(|e| format!("Failed to open local file '{}': {e}", file_path.display()))?;
    let mut buffer = Vec::new();
    let read_limit = (max_bytes as u64).saturating_add(1);
    let bytes_read = file
        .take(read_limit)
        .read_to_end(&mut buffer)
        .await
        .map_err(|e| format!("Failed to read local file '{}': {e}", file_path.display()))?;

    if bytes_read > max_bytes {
        return Err(format!(
            "Local file '{}' exceeds the maximum allowed size of {max_bytes} bytes",
            file_path.display()
        ));
    }

    Ok(buffer)
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn list_workspace_file_paths(
    session_id: String,
    max_depth: usize,
) -> Result<Vec<String>, String> {
    crate::agent::references::list_workspace_relative_paths(&session_id, max_depth).await
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn list_workspace_file_paths_for_path(
    workspace_path: String,
    max_depth: usize,
) -> Result<Vec<String>, String> {
    crate::agent::references::list_relative_paths_in_root(Path::new(&workspace_path), max_depth)
        .await
}

pub async fn resolve_workspace_scoped_file_path(
    file_path: &Path,
    workspace_dir: &Path,
) -> Result<PathBuf, String> {
    let canonical_workspace = tokio::fs::canonicalize(workspace_dir).await.map_err(|e| {
        format!(
            "Failed to resolve workspace directory '{}': {e}",
            workspace_dir.display()
        )
    })?;
    let canonical_file = tokio::fs::canonicalize(file_path).await.map_err(|e| {
        format!(
            "Failed to resolve local file '{}': {e}",
            file_path.display()
        )
    })?;

    if !canonical_file.starts_with(&canonical_workspace) {
        return Err(format!(
            "Local file '{}' is outside the session workspace '{}'",
            canonical_file.display(),
            canonical_workspace.display()
        ));
    }

    Ok(canonical_file)
}

#[cfg(feature = "gui")]
#[tauri::command]
pub async fn start_docker_desktop() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        // Try well-known install paths first, then user-local installs.
        let program_files =
            std::env::var("ProgramFiles").unwrap_or_else(|_| "C:\\Program Files".to_string());
        let program_files_x86 = std::env::var("ProgramFiles(x86)")
            .unwrap_or_else(|_| "C:\\Program Files (x86)".to_string());
        let local_app_data = std::env::var("LOCALAPPDATA").unwrap_or_default();

        let mut candidates = vec![
            format!("{}\\Docker\\Docker\\Docker Desktop.exe", program_files),
            format!("{}\\Docker\\Docker\\Docker Desktop.exe", program_files_x86),
        ];
        if !local_app_data.is_empty() {
            candidates.push(format!("{}\\Docker\\Docker Desktop.exe", local_app_data));
        }

        for path in &candidates {
            if std::path::Path::new(path).exists() {
                std::process::Command::new(path)
                    .spawn()
                    .map_err(|e| format!("Failed to launch Docker Desktop: {}", e))?;
                return Ok(());
            }
        }
        Err("Docker Desktop not found. Please install it from https://www.docker.com/products/docker-desktop/".to_string())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-a")
            .arg("Docker")
            .spawn()
            .map_err(|e| format!("Failed to launch Docker Desktop: {}", e))?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        Err(
            "Start the Docker daemon manually (for example via your distribution's Docker Desktop app or: sudo systemctl start docker).".to_string(),
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        Err("Unsupported operating system".to_string())
    }
}

#[cfg(feature = "gui")]
#[tauri::command]
pub fn docker_desktop_launch_supported() -> bool {
    cfg!(any(target_os = "windows", target_os = "macos"))
}

/// Verifies that the Docker CLI is available and the daemon is reachable.
#[cfg(feature = "gui")]
#[tauri::command]
pub async fn check_docker_health() -> Result<(), String> {
    WorkspaceRuntimeManager::healthcheck()
        .await
        .map_err(|e| e.to_agent_string())
}

/// Result of a lightweight PATH probe for MCP/runtime onboarding.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeProbeResult {
    pub node: bool,
    pub npx: bool,
    pub python: bool,
    pub uv: bool,
}

/// Checks whether common MCP runtime binaries exist on PATH.
///
/// Used by Chat hub onboarding and recipe walkthroughs before installing
/// stdio MCP servers that depend on `npx` / `uv`.
#[cfg(feature = "gui")]
#[tauri::command]
pub fn probe_runtime_binaries() -> RuntimeProbeResult {
    use crate::utils::platform::command_exists;

    RuntimeProbeResult {
        node: command_exists("node"),
        npx: command_exists("npx"),
        python: command_exists("python3") || command_exists("python"),
        uv: command_exists("uv"),
    }
}

#[cfg(test)]
mod bounded_read_tests {
    use super::read_file_bounded;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[tokio::test]
    async fn read_file_bounded_allows_files_up_to_limit() {
        let mut file = NamedTempFile::new().expect("temp file");
        file.write_all(b"hello!").expect("write bytes");
        file.flush().expect("flush");

        let exact = read_file_bounded(file.path(), 6)
            .await
            .expect("exact limit should succeed");
        assert_eq!(exact, b"hello!");
    }

    #[tokio::test]
    async fn read_file_bounded_rejects_oversized_file() {
        let mut file = NamedTempFile::new().expect("temp file");
        file.write_all(b"1234567").expect("write bytes");
        file.flush().expect("flush");

        let err = read_file_bounded(file.path(), 6)
            .await
            .expect_err("file over limit must be rejected");
        assert!(
            err.contains("exceeds the maximum allowed size of 6 bytes"),
            "{err}"
        );
    }
}
