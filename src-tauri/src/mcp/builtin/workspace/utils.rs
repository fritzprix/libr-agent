use crate::mcp::builtin::utils::path_starts_with;
use crate::models::system_settings::SystemSettings;
use crate::models::workspace_isolation::DEFAULT_DOCKER_WORKDIR;
use crate::session_isolation::IsolationLevel;
use regex::Regex;
use std::ffi::OsStr;
use std::path::{Component, Path};

pub const INTERNAL_WORKSPACE_STATE_DIR: &str = ".libragent";
pub const INTERNAL_WORKSPACE_TMP_DIR: &str = "tmp";
pub const INTERNAL_WORKSPACE_EXPORTS_DIR: &str = "exports";
pub const INTERNAL_WORKSPACE_TOOL_RESULTS_DIR: &str = "tool-results";
pub const MAX_SYNC_EXECUTION_TIMEOUT_SECONDS: u64 = 300;
/// Alias kept for call sites; single source of truth is `DEFAULT_DOCKER_WORKDIR`.
pub const DOCKER_WORKSPACE_ROOT: &str = DEFAULT_DOCKER_WORKDIR;

/// Get configured shell isolation level from settings
/// Returns the configured isolation level or Medium as default
pub async fn get_shell_isolation_level() -> IsolationLevel {
    SystemSettings::load_global()
        .await
        .shell_isolation_level
        .into()
}

/// Whether persistent shells should source conda/nvm integration scripts on startup.
/// Defaults to false (opt-in).
pub async fn get_shell_runtime_bootstrap_enabled() -> bool {
    SystemSettings::load_global().await.shell_runtime_bootstrap
}

/// Get diff context lines from settings (defaults to 3)
pub async fn get_diff_context_lines() -> usize {
    crate::models::advanced_settings::AdvancedSettings::load_global()
        .await
        .diff_context_lines
}

pub fn default_sync_execution_timeout() -> u64 {
    crate::config::default_execution_timeout().min(MAX_SYNC_EXECUTION_TIMEOUT_SECONDS)
}

pub fn max_sync_execution_timeout() -> u64 {
    MAX_SYNC_EXECUTION_TIMEOUT_SECONDS
}

/// Resolve the timeout for synchronous shell execution.
///
/// Sync shell tools block the agent workflow, so they must stay bounded and
/// redirect longer work to background process APIs instead.
pub fn resolve_sync_timeout(timeout: Option<u64>) -> Result<u64, u64> {
    let resolved = timeout.unwrap_or_else(default_sync_execution_timeout);
    let max_timeout = max_sync_execution_timeout();

    if resolved > max_timeout {
        Err(max_timeout)
    } else {
        Ok(resolved)
    }
}

/// Remove sensitive flags from command for logging
/// Shared utility used across workspace server components
///
/// # Security
/// This function sanitizes commands before storing them in logs or ProcessRegistry
/// to prevent revealing sensitive implementation details like stdin-based password transmission.
///
/// # Examples
/// ```rust
/// use tauri_mcp_agent_lib::mcp::builtin::workspace::utils::sanitize_command_for_logging;
///
/// let cmd = "sudo -S apt install vim";
/// let sanitized = sanitize_command_for_logging(cmd);
/// assert_eq!(sanitized, "sudo apt install vim");
/// ```
pub fn sanitize_command_for_logging(command: &str) -> String {
    // Remove -S flag (read password from stdin) wherever it appears as a standalone flag
    // This is a simple regex replacement and does not respect quotes, which is acceptable for logging sanitization
    // (better to over-sanitize than leak security details)
    let re = Regex::new(r"(^|\s)-S\b").unwrap();
    let sanitized = re.replace_all(command, "$1").to_string();

    // Clean up any double spaces created by removal
    let re_spaces = Regex::new(r"\s+").unwrap();
    let sanitized = re_spaces.replace_all(&sanitized, " ").to_string();
    let sanitized = sanitized.trim().to_string();

    // Truncate if too long (safe string slicing)
    crate::utils::truncate_chars(&sanitized, 100)
}

pub fn is_internal_workspace_artifact_path(workspace_root: &Path, path: &Path) -> bool {
    let relative_path = path
        .strip_prefix(workspace_root)
        .ok()
        .map(Path::to_path_buf)
        .or_else(|| {
            let canonical_workspace_root = workspace_root.canonicalize().ok()?;
            let canonical_path = path.canonicalize().ok()?;
            canonical_path
                .strip_prefix(&canonical_workspace_root)
                .ok()
                .map(Path::to_path_buf)
        });

    let Some(relative_path) = relative_path else {
        return false;
    };

    let mut components = relative_path.components();
    matches!(
        (components.next(), components.next()),
        (
            Some(Component::Normal(first)),
            Some(Component::Normal(second))
        ) if first == OsStr::new(INTERNAL_WORKSPACE_STATE_DIR)
            && is_internal_workspace_artifact_subdir(second)
    )
}

fn is_internal_workspace_artifact_subdir(name: &OsStr) -> bool {
    name == OsStr::new(INTERNAL_WORKSPACE_TMP_DIR)
        || name == OsStr::new(INTERNAL_WORKSPACE_EXPORTS_DIR)
        || name == OsStr::new(INTERNAL_WORKSPACE_TOOL_RESULTS_DIR)
}

/// Normalize workspace paths for agent-facing output (forward slashes on Windows).
pub fn normalize_workspace_path(path: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        path.replace('\\', "/")
    }
    #[cfg(not(target_os = "windows"))]
    {
        path.to_string()
    }
}

/// Resolve the workspace root shown to the agent and returned in shell tool responses.
pub fn effective_workspace_root(is_docker: bool, host_workspace: &Path) -> String {
    effective_workspace_root_with_docker_root(is_docker, host_workspace, DOCKER_WORKSPACE_ROOT)
}

pub fn effective_workspace_root_with_docker_root(
    is_docker: bool,
    host_workspace: &Path,
    docker_root: &str,
) -> String {
    if is_docker {
        docker_root.trim_end_matches('/').to_string()
    } else {
        normalize_workspace_path(&host_workspace.to_string_lossy())
    }
}

/// Format persistent-shell CWD for agent context (relative to workspace root when possible).
pub fn display_shell_cwd(raw_cwd: &str, workspace_dir: &str, is_docker: bool) -> String {
    let cwd = normalize_workspace_path(raw_cwd);
    let root = workspace_dir.trim_end_matches('/');

    if is_docker {
        if cwd == root {
            ".".to_string()
        } else if let Some(relative) = cwd.strip_prefix(&format!("{root}/")) {
            format!("./{relative}")
        } else {
            cwd
        }
    } else if cwd.starts_with(workspace_dir) {
        cwd.replacen(workspace_dir, ".", 1)
    } else {
        cwd
    }
}

/// Helper to check if a session is Docker isolated.
pub async fn is_session_docker_isolated(session_id: &str) -> bool {
    session_docker_root(session_id).await.0
}

/// Temp-directory variables every shell command gets (#2946). `TMPDIR` is the
/// POSIX name, `TEMP` and `TMP` the Windows ones; a tool that asks the OS for a
/// temp directory then writes inside the session instead of the shared one.
pub const SESSION_TEMP_ENV_KEYS: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];

/// Point the temp-directory variables at `dir` (#2946).
///
/// A value the call itself passed in `env` wins: the agent asked for that path
/// explicitly, and the shell must not silently redirect it. Everything else
/// gets the session scratch directory.
pub fn set_session_temp_env(env_vars: &mut std::collections::HashMap<String, String>, dir: &str) {
    for key in SESSION_TEMP_ENV_KEYS {
        env_vars
            .entry(key.to_string())
            .or_insert_with(|| dir.to_string());
    }
}

/// Add this session's scratch directory as its temp directory (#2946).
///
/// Host sessions get the real path (`{data_dir}/workspaces/<session_id>/.libragent/tmp`).
/// Docker sessions get `/tmp`, which the runtime binds to the same scratch
/// directory, so a container path never leaks to the host and both scopes see
/// the same files. The scratch directory is created when missing (#3728); a
/// session whose directory cannot be created still runs and keeps the OS
/// default.
pub fn add_session_temp_env(
    session_id: &str,
    is_docker: bool,
    env_vars: &mut std::collections::HashMap<String, String>,
) {
    if is_docker {
        set_session_temp_env(env_vars, "/tmp");
        return;
    }
    match crate::session::get_session_manager() {
        Ok(manager) => set_host_session_temp_env(manager, session_id, env_vars),
        Err(error) => log::warn!(
            "No session scratch directory for {session_id} ({error}); shell keeps the OS temp directory"
        ),
    }
}

/// Host temp env core (#3728): the directory must exist before a shell gets
/// it. A session created before #2946 — or one whose scratch directory was
/// removed outside LibrAgent — has none, and handing the shell that dead path
/// fails its first temp-file write. Create the missing directory; when
/// creation fails, keep the OS default instead.
pub(crate) fn set_host_session_temp_env(
    manager: &crate::session::SessionManager,
    session_id: &str,
    env_vars: &mut std::collections::HashMap<String, String>,
) {
    let dir = manager.get_session_scratch_dir_unverified(session_id);
    let dir = if dir.is_dir() {
        dir
    } else {
        match std::fs::create_dir_all(&dir) {
            Ok(()) => dir,
            Err(error) => {
                log::warn!(
                    "Failed to create session scratch directory {} for {session_id} ({error}); shell keeps the OS temp directory",
                    dir.display()
                );
                std::env::temp_dir()
            }
        }
    };
    set_session_temp_env(env_vars, &dir.display().to_string());
}

/// Adds this session's wake URL to a shell environment.
///
/// Host sessions get the loopback URL. Managed Docker sessions get the
/// `host.docker.internal` URL of the wake listener, or no URL (and a logged
/// error) while that listener is not running. Attached containers are never
/// created by LibrAgent, so they have no host mapping and get none.
pub async fn add_wake_url_env(
    session_id: &str,
    env_vars: &mut std::collections::HashMap<String, String>,
) {
    use crate::models::workspace_isolation::WorkspaceIsolationMode;
    use crate::repositories::session_repository::SessionRepository;

    let session = match crate::state::try_get_session_repository() {
        Some(session_repo) => session_repo.get_session(session_id).await.ok().flatten(),
        None => None,
    };
    let docker = session
        .as_ref()
        .filter(|session| session.workspace_isolation == WorkspaceIsolationMode::Docker);

    let url = match docker {
        None => Some(crate::server::wake::wake_url_for(session_id)),
        Some(session)
            if session
                .docker_config
                .as_ref()
                .is_some_and(|config| config.is_attach()) =>
        {
            None
        }
        Some(_) => {
            let url = crate::server::wake::docker_wake_url_for(session_id).await;
            if url.is_none() {
                log::error!(
                    "No wake URL for Docker session {session_id}: {}",
                    crate::server::wake_listener::last_error()
                        .unwrap_or_else(|| "wake listener is not running".to_string())
                );
            }
            url
        }
    };
    if let Some(url) = url {
        env_vars.insert(crate::server::wake::WAKE_URL_ENV.to_string(), url);
    }
}

/// Single DB read for Docker isolation + configured workdir (`/workspace` or attach `/app`).
pub async fn session_docker_root(session_id: &str) -> (bool, String) {
    use crate::models::workspace_isolation::WorkspaceIsolationMode;
    use crate::repositories::session_repository::SessionRepository;

    if let Some(session_repo) = crate::state::try_get_session_repository() {
        if let Ok(Some(session)) = session_repo.get_session(session_id).await {
            let is_docker = session.workspace_isolation == WorkspaceIsolationMode::Docker;
            let workdir = session
                .docker_config
                .as_ref()
                .map(|config| config.workdir().to_string())
                .unwrap_or_else(|| DEFAULT_DOCKER_WORKDIR.to_string());
            return (is_docker, workdir);
        }
    }
    (false, DEFAULT_DOCKER_WORKDIR.to_string())
}

/// Why `runShell` with `asRoot` cannot run in this session, or `None` when it can.
pub async fn root_exec_blocker(session_id: &str) -> Option<crate::services::RootExecBlocker> {
    use crate::repositories::session_repository::SessionRepository;

    let session = match crate::state::try_get_session_repository() {
        Some(session_repo) => session_repo.get_session(session_id).await.ok().flatten(),
        None => None,
    };
    root_exec_blocker_for(session.as_ref())
}

/// [`root_exec_blocker`] for a loaded session; no session counts as a host session.
pub fn root_exec_blocker_for(
    session: Option<&crate::repositories::SessionMetadata>,
) -> Option<crate::services::RootExecBlocker> {
    match session {
        Some(session) => crate::services::WorkspaceRuntimeManager::root_exec_blocker(session),
        None => Some(crate::services::RootExecBlocker::HostSession),
    }
}

/// The tool result for an `asRoot` call that this session can never run.
pub fn root_exec_unavailable_result(
    blocker: crate::services::RootExecBlocker,
) -> crate::mcp::types::MCPResult {
    use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
    use crate::services::RootExecBlocker;

    let guidance = match blocker {
        RootExecBlocker::HostSession => vec![
            "Run the command again without asRoot".to_string(),
            "LibrAgent does not get root on the host: ask the user to install system packages"
                .to_string(),
        ],
        RootExecBlocker::AttachedContainer => vec![
            "Run the command again without asRoot".to_string(),
            "Ask the user to install system packages in the attached container outside LibrAgent (for example with docker exec -u 0)"
                .to_string(),
        ],
    };
    guided_error(
        ErrorCategory::PermissionDenied,
        blocker.message(),
        ToolGroup::Workspace,
    )
    .guidance(guidance)
    .to_mcp_result()
}

/// Takes the root-exec lock of the session container (see [`crate::services::RootExecLease`]).
pub async fn begin_root_exec(session_id: &str) -> Result<crate::services::RootExecLease, String> {
    use crate::repositories::session_repository::SessionRepository;

    let session = match crate::state::try_get_session_repository() {
        Some(session_repo) => session_repo
            .get_session(session_id)
            .await
            .map_err(|error| error.to_string())?,
        None => None,
    };
    let session = session.ok_or_else(|| {
        crate::services::RootExecBlocker::HostSession
            .message()
            .to_string()
    })?;
    crate::services::WorkspaceRuntimeManager::begin_root_exec(&session)
        .map_err(|error| error.to_string())
}

/// CWD reported by isolated/async shell tools for a session.
pub async fn effective_command_cwd(session_id: &str, host_workspace: &Path) -> String {
    let (is_docker, docker_root) = session_docker_root(session_id).await;
    effective_workspace_root_with_docker_root(is_docker, host_workspace, &docker_root)
}

/// Resolve optional `cwd` for host-isolated `runShell` / `runPowerShell`.
///
/// Relative paths are anchored at the session workspace. Absolute paths must stay
/// inside that workspace or, when `allow_linked_worktrees` is on (the same setting file
/// tools follow), one of its linked git worktrees. Returns `None` when `cwd` is omitted/blank.
pub fn resolve_isolated_shell_cwd(
    workspace: &Path,
    cwd: Option<&str>,
    allow_linked_worktrees: bool,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    let candidate = {
        let path = std::path::Path::new(raw);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.join(path)
        }
    };

    let canonical_workspace =
        std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    let canonical_cwd = std::fs::canonicalize(&candidate).map_err(|e| {
        format!(
            "cwd '{}' does not exist or cannot be resolved: {e}",
            candidate.display()
        )
    })?;

    if !canonical_cwd.is_dir() {
        return Err(format!(
            "cwd '{}' is not a directory",
            canonical_cwd.display()
        ));
    }

    let within_workspace = path_starts_with(&canonical_cwd, &canonical_workspace)
        || (allow_linked_worktrees
            && crate::mcp::builtin::utils::linked_worktree_roots(&canonical_workspace)
                .iter()
                .any(|root| path_starts_with(&canonical_cwd, root)));
    if !within_workspace {
        return Err(format!(
            "cwd '{}' escapes the session workspace '{}'",
            canonical_cwd.display(),
            canonical_workspace.display()
        ));
    }

    Ok(Some(canonical_cwd))
}

/// Resolve optional `cwd` for Docker-isolated `runShell` / `spawnProcess`.
///
/// Container paths do not exist on the host, so this is purely lexical: relative paths
/// are anchored at `docker_root`, absolute paths must already be under it, and `..`
/// may not climb out of it. Returns `None` when `cwd` is omitted/blank.
pub fn resolve_docker_shell_cwd(
    docker_root: &str,
    cwd: Option<&str>,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    let split = |value: &str| -> Vec<String> {
        value
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(str::to_string)
            .collect()
    };
    let root = split(docker_root);

    let mut resolved = if raw.starts_with('/') {
        Vec::new()
    } else {
        root.clone()
    };
    for part in raw
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
    {
        if part == ".." {
            if resolved.pop().is_none() {
                return Err(format!(
                    "cwd '{raw}' escapes the container workspace '{docker_root}'"
                ));
            }
        } else {
            resolved.push(part.to_string());
        }
    }

    if !resolved.starts_with(&root) {
        return Err(format!(
            "cwd '{raw}' escapes the container workspace '{docker_root}'"
        ));
    }

    Ok(Some(std::path::PathBuf::from(format!(
        "/{}",
        resolved.join("/")
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tempfile::tempdir;

    // #2946: every temp-directory variable points at the session scratch
    // directory, so a tool that asks the OS for a temp dir stays in the session.
    #[test]
    fn temp_env_vars_point_at_the_scratch_dir() {
        let mut env = std::collections::HashMap::new();
        set_session_temp_env(&mut env, "/data/workspaces/s1/.libragent/tmp");
        for key in SESSION_TEMP_ENV_KEYS {
            assert_eq!(
                env.get(key).map(String::as_str),
                Some("/data/workspaces/s1/.libragent/tmp"),
                "{key} must point at the session scratch directory"
            );
        }

        // An explicit `env` value from the call wins: the agent asked for that
        // path, and the shell must not silently redirect it.
        let mut env = std::collections::HashMap::from([(
            "TMPDIR".to_string(),
            "/workspace/.cache".to_string(),
        )]);
        set_session_temp_env(&mut env, "/data/workspaces/s1/.libragent/tmp");
        assert_eq!(
            env.get("TMPDIR").map(String::as_str),
            Some("/workspace/.cache")
        );
        assert_eq!(
            env.get("TEMP").map(String::as_str),
            Some("/data/workspaces/s1/.libragent/tmp")
        );
    }

    // #2946: the shell's temp variables follow the session scope. Host sessions
    // get the real scratch path, Docker sessions `/tmp` (the runtime binds it to
    // the same directory), and an explicit `env` value from the call still wins.
    #[test]
    fn add_session_temp_env_chooses_the_session_scope() {
        let session_id = "temp-env-session";

        let mut docker_env = std::collections::HashMap::new();
        add_session_temp_env(session_id, true, &mut docker_env);
        for key in SESSION_TEMP_ENV_KEYS {
            assert_eq!(
                docker_env.get(key).map(String::as_str),
                Some("/tmp"),
                "{key} must stay inside the container"
            );
        }

        // A container path never reaches the host: the host value is the scratch path.
        let mut host_env = std::collections::HashMap::new();
        add_session_temp_env(session_id, false, &mut host_env);
        let scratch = crate::session::get_session_manager()
            .expect("session manager")
            .get_session_scratch_dir_unverified(session_id)
            .display()
            .to_string();
        assert_ne!(scratch, "/tmp");
        for key in SESSION_TEMP_ENV_KEYS {
            assert_eq!(
                host_env.get(key).map(String::as_str),
                Some(scratch.as_str()),
                "{key} must point at the session scratch directory"
            );
        }

        let mut explicit =
            std::collections::HashMap::from([("TMP".to_string(), "/workspace/.cache".to_string())]);
        add_session_temp_env(session_id, false, &mut explicit);
        assert_eq!(
            explicit.get("TMP").map(String::as_str),
            Some("/workspace/.cache")
        );
    }

    // #3728: the scratch dir is created when missing, so a resumed session's
    // shell never gets a dead TMPDIR.
    #[test]
    fn session_temp_env_creates_a_missing_scratch_dir() {
        let temp = tempdir().expect("tempdir");
        let manager = crate::session::SessionManager::new_with_base_dir(temp.path().to_path_buf())
            .expect("session manager");
        let session_id = "missing-scratch-session";
        let scratch = manager.get_session_scratch_dir_unverified(session_id);
        assert!(!scratch.exists(), "precondition: no scratch dir yet");

        let mut env = std::collections::HashMap::new();
        set_host_session_temp_env(&manager, session_id, &mut env);

        assert!(
            scratch.is_dir(),
            "the missing scratch dir must be created before the shell gets it"
        );
        for key in SESSION_TEMP_ENV_KEYS {
            assert_eq!(
                env.get(key).map(String::as_str),
                Some(scratch.display().to_string().as_str()),
                "{key} must point at the created scratch directory"
            );
        }
    }

    // #3728: when the scratch dir cannot be created, the shell keeps the OS
    // temp directory instead of a dead path.
    #[test]
    fn session_temp_env_falls_back_to_os_temp_when_scratch_cannot_be_created() {
        let temp = tempdir().expect("tempdir");
        let manager = crate::session::SessionManager::new_with_base_dir(temp.path().to_path_buf())
            .expect("session manager");
        let session_id = "blocked-scratch-session";
        // A regular file where the session directory must go makes
        // create_dir_all fail (ENOTDIR on POSIX, ERROR_ALREADY_EXISTS-ish on
        // Windows) — the same shape as an externally damaged session tree.
        let blocker = temp.path().join("workspaces").join(session_id);
        std::fs::create_dir_all(blocker.parent().expect("parent")).expect("workspaces dir");
        std::fs::write(&blocker, b"x").expect("blocker file");

        let mut env = std::collections::HashMap::new();
        set_host_session_temp_env(&manager, session_id, &mut env);

        let os_temp = std::env::temp_dir().display().to_string();
        for key in SESSION_TEMP_ENV_KEYS {
            assert_eq!(
                env.get(key).map(String::as_str),
                Some(os_temp.as_str()),
                "{key} must fall back to the OS temp directory"
            );
        }
    }

    #[test]
    fn docker_cwd_accepts_root_relative_and_absolute_under_root() {
        let root = "/testbed";
        let p = |cwd| resolve_docker_shell_cwd(root, Some(cwd)).unwrap();

        assert_eq!(resolve_docker_shell_cwd(root, None).unwrap(), None);
        assert_eq!(resolve_docker_shell_cwd(root, Some("  ")).unwrap(), None);
        assert_eq!(p("/testbed"), Some(PathBuf::from("/testbed")));
        assert_eq!(p("."), Some(PathBuf::from("/testbed")));
        assert_eq!(p("src/pkg"), Some(PathBuf::from("/testbed/src/pkg")));
        assert_eq!(p("./src/../tests"), Some(PathBuf::from("/testbed/tests")));
        assert_eq!(p("/testbed/src/"), Some(PathBuf::from("/testbed/src")));
    }

    #[test]
    fn docker_cwd_rejects_paths_outside_the_container_root() {
        let root = "/testbed";
        for cwd in [
            "..",
            "../etc",
            "src/../../etc",
            "/etc",
            "/testbed/../etc",
            "/testbedx",
        ] {
            assert!(
                resolve_docker_shell_cwd(root, Some(cwd)).is_err(),
                "{cwd} must be rejected"
            );
        }
    }

    #[test]
    fn docker_cwd_handles_trailing_slash_and_root_slash() {
        assert_eq!(
            resolve_docker_shell_cwd("/workspace/", Some("a")).unwrap(),
            Some(PathBuf::from("/workspace/a"))
        );
        assert_eq!(
            resolve_docker_shell_cwd("/", Some("/usr")).unwrap(),
            Some(PathBuf::from("/usr"))
        );
    }

    #[test]
    fn test_sanitize_sudo_s_flag() {
        assert_eq!(
            sanitize_command_for_logging("sudo -S apt install vim"),
            "sudo apt install vim"
        );

        // Handle -S in different positions
        assert_eq!(
            sanitize_command_for_logging("sudo -p 'prompt' -S apt update"),
            "sudo -p 'prompt' apt update"
        );
    }

    #[test]
    fn test_sanitize_no_change_needed() {
        assert_eq!(
            sanitize_command_for_logging("sudo apt install vim"),
            "sudo apt install vim"
        );

        assert_eq!(sanitize_command_for_logging("ls -la"), "ls -la");
    }

    #[test]
    fn test_truncate_long_commands() {
        let long_cmd = "a".repeat(150);
        let result = sanitize_command_for_logging(&long_cmd);
        assert_eq!(result.len(), 103); // 100 + "..."
        assert!(result.ends_with("..."));
    }

    #[test]
    fn test_sanitize_multiple_sudo_occurrences() {
        // Note: Our simple sanitizer removes -S everywhere, even inside quotes.
        // This is acceptable for logging purposes.
        assert_eq!(
            sanitize_command_for_logging("sudo -S echo 'sudo -S test'"),
            "sudo echo 'sudo test'"
        );
    }

    #[test]
    fn internal_workspace_artifact_detection_is_precise() {
        let workspace_root = PathBuf::from("/workspace");

        assert!(is_internal_workspace_artifact_path(
            &workspace_root,
            &workspace_root.join(".libragent/tmp/process_123/stdout"),
        ));
        assert!(is_internal_workspace_artifact_path(
            &workspace_root,
            &workspace_root.join(".libragent/exports/packages/export.zip"),
        ));
        assert!(is_internal_workspace_artifact_path(
            &workspace_root,
            &workspace_root.join(".libragent/tool-results/output.txt"),
        ));
        assert!(!is_internal_workspace_artifact_path(
            &workspace_root,
            &workspace_root.join(".libragent/teamwork.json"),
        ));
        assert!(!is_internal_workspace_artifact_path(
            &workspace_root,
            &workspace_root.join("tmp/process_123/stdout"),
        ));
    }

    #[cfg(unix)]
    #[test]
    fn internal_workspace_artifact_detection_handles_canonical_workspace_paths() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let temp_dir = tempdir().expect("temp dir");
        let real_workspace_root = temp_dir.path().join("real-workspace");
        fs::create_dir_all(real_workspace_root.join(".libragent/tmp/process_123"))
            .expect("internal tmp dir");
        let stdout_path = real_workspace_root.join(".libragent/tmp/process_123/stdout");
        fs::write(&stdout_path, "test output").expect("stdout artifact");

        let symlinked_workspace_root = temp_dir.path().join("workspace-link");
        symlink(&real_workspace_root, &symlinked_workspace_root).expect("workspace symlink");

        assert!(is_internal_workspace_artifact_path(
            &symlinked_workspace_root,
            &stdout_path,
        ));
    }

    #[test]
    fn test_effective_workspace_root_for_docker_and_host() {
        let host = PathBuf::from("/home/user/project");
        assert_eq!(effective_workspace_root(true, &host), DOCKER_WORKSPACE_ROOT);
        assert_eq!(effective_workspace_root(false, &host), "/home/user/project");
    }

    #[test]
    fn test_resolve_isolated_shell_cwd_relative_and_escape() {
        let root = tempdir().expect("tempdir");
        let nested = root.path().join("nested");
        std::fs::create_dir_all(&nested).expect("mkdir nested");

        let resolved = resolve_isolated_shell_cwd(root.path(), Some("nested"), true)
            .expect("resolve ok")
            .expect("some cwd");
        assert_eq!(
            std::fs::canonicalize(&resolved).unwrap(),
            std::fs::canonicalize(&nested).unwrap()
        );

        assert!(resolve_isolated_shell_cwd(root.path(), None, true)
            .unwrap()
            .is_none());

        let outside = tempdir().expect("outside");
        let err = resolve_isolated_shell_cwd(
            root.path(),
            Some(outside.path().to_str().expect("utf8 path")),
            true,
        )
        .expect_err("escape must fail");
        assert!(
            err.contains("escapes the session workspace"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn test_resolve_isolated_shell_cwd_allows_linked_worktree() {
        use crate::mcp::builtin::utils::linked_worktrees::test_support::{add_worktree, main_repo};

        let parent = tempdir().expect("tempdir");
        let repo = main_repo(parent.path());
        let worktree = add_worktree(&repo, "worker");

        let resolved =
            resolve_isolated_shell_cwd(&repo, Some(worktree.to_str().expect("utf8")), true)
                .expect("linked worktree cwd allowed")
                .expect("some cwd");
        assert_eq!(resolved, std::fs::canonicalize(&worktree).unwrap());

        let err = resolve_isolated_shell_cwd(&repo, Some(worktree.to_str().expect("utf8")), false)
            .expect_err("setting off must reject the sibling worktree");
        assert!(
            err.contains("escapes the session workspace"),
            "unexpected err: {err}"
        );
    }

    #[test]
    fn test_display_shell_cwd_for_docker_and_host() {
        assert_eq!(
            display_shell_cwd("/workspace/src", "/workspace", true),
            "./src"
        );
        assert_eq!(display_shell_cwd("/workspace", "/workspace", true), ".");
        assert_eq!(
            display_shell_cwd("/home/user/project/src", "/home/user/project", false),
            "./src"
        );
        assert_eq!(
            display_shell_cwd("/home/user/project", "/home/user/project", false),
            "."
        );
        assert_eq!(
            display_shell_cwd("/tmp/other", "/home/user/project", false),
            "/tmp/other"
        );
        assert_eq!(
            display_shell_cwd("/home/user", "/workspace", true),
            "/home/user"
        );
    }
}
