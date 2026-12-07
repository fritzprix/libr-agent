/// Persistent Shell Session Manager
///
/// Provides STDIO-based persistent shell sessions for state preservation
/// (working directory, environment variables) without PTY complexity.
///
/// Key features:
/// - Cross-platform unified logic (bash for Unix, PowerShell/Cmd for Windows)
/// - Sentinel-based command synchronization (no timing dependencies)
/// - UTF-8 lossy conversion for robust encoding handling
/// - Separate stdout/stderr streams
/// - Exit code capture for error handling
///
/// Phase modules: [`framing`](super::framing) builds the command text and
/// sentinels, [`spawn`](super::spawn) wires the platform process, and
/// [`io_pump`](super::io_pump) reads one command's output from both streams.
use anyhow::Result;
use std::path::PathBuf;

#[cfg(windows)]
use super::framing::powershell_framed_script;
use super::framing::{generate_sentinel, STDERR_EOF_MARKER};
use super::secrets::SecretMap;
#[cfg(windows)]
use super::spawn::kill_on_close_job;
use super::{io_pump, spawn};
use crate::session_isolation::{PathMappingLayer, ShellType, SpawnedShell};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};
use tracing::debug;
#[cfg(unix)]
use tracing::warn;

/// Persistent shell session with state preservation
///
/// Maintains a single shell process with redirected stdio streams,
/// allowing commands to preserve working directory, environment variables,
/// and other shell state across multiple executions.
pub struct PersistentShell {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: BufReader<ChildStderr>,
    session_id: String,
    #[cfg(windows)]
    shell_type: ShellType,
    path_mapper: Option<PathMappingLayer>,
    last_known_cwd: String,
    /// Unix #3155: holds the app-exit watch; drop starts a reaper that keeps
    /// the poller armed until the group empties (or the app dies).
    #[cfg(unix)]
    _app_exit_watch: Option<crate::utils::process::ProcessTreeAppExitWatch>,
}

impl PersistentShell {
    /// Create a new persistent shell session
    ///
    /// # Arguments
    /// * `session_id` - Unique identifier for this shell session
    /// * `workspace_path` - Working directory for the shell session
    /// * `shell_type` - Type of shell to spawn (Bash, PowerShell, or Cmd)
    ///
    /// # Platform-specific behavior
    /// - Unix: Spawns `bash --norc --noprofile` (shell_type must be Bash)
    /// - Windows (PowerShell): Spawns `powershell.exe -NoProfile -NoLogo -NonInteractive`
    /// - Windows (Cmd): Spawns `cmd.exe /Q /K` (no echo, keep running)
    pub async fn new(
        session_id: String,
        workspace_path: PathBuf,
        shell_type: ShellType,
    ) -> Result<Self> {
        Self::new_with_env(session_id, workspace_path, shell_type, &SecretMap::new()).await
    }

    /// Like [`Self::new`], with session secrets in the shell environment.
    ///
    /// Secrets are applied before the variables the app sets, so they never
    /// override one of them.
    pub async fn new_with_env(
        session_id: String,
        workspace_path: PathBuf,
        shell_type: ShellType,
        secrets: &SecretMap,
    ) -> Result<Self> {
        let mut cmd =
            spawn::build_shell_command(&session_id, &workspace_path, shell_type, secrets)?;

        let initial_cwd = workspace_path.to_string_lossy().to_string();

        let mut child = cmd.spawn()?;

        // Windows #3113: put the shell in a kill-on-close job so its whole tree
        // dies with the app process, even if no explicit cleanup runs.
        // `Child::id()` is None only for a reaped child, which cannot happen here.
        #[cfg(windows)]
        if let Some(pid) = child.id() {
            kill_on_close_job::assign_process(pid);
        }

        // Unix #3155: job-object equivalent. Hold the watch for this shell's
        // life; drop reaps the watcher after it self-disarms (or on app death).
        // Warn-only: a missing watcher is a leak, not a reason to fail create.
        #[cfg(unix)]
        let app_exit_watch = child.id().and_then(|pid| {
            match crate::utils::process::watch_process_tree_on_app_exit(pid) {
                Ok(watch) => Some(watch),
                Err(err) => {
                    warn!(
                        "Persistent shell for session {session_id}: app-exit tree watcher not armed, \
                         the shell tree may outlive the app: {err}"
                    );
                    None
                }
            }
        });

        #[allow(unused_mut)]
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("Persistent shell missing stdin pipe"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| anyhow::anyhow!("Persistent shell missing stdout pipe"))?,
        );
        let stderr = BufReader::new(
            child
                .stderr
                .take()
                .ok_or_else(|| anyhow::anyhow!("Persistent shell missing stderr pipe"))?,
        );

        #[cfg(windows)]
        {
            match shell_type {
                ShellType::PowerShell => {
                    // UTF-8 without BOM. Encoding.UTF8 includes a preamble that
                    // PowerShell prepends when piping to native stdin.
                    let setup_cmd = format!(
                        "{}\n",
                        crate::utils::powershell_encoding::SET_UTF8_NO_BOM_VOIDED
                    );
                    stdin.write_all(setup_cmd.as_bytes()).await?;
                    stdin.flush().await?;
                    debug!("Configuring PowerShell encoding to UTF-8 without BOM");
                }
                ShellType::Bash => {
                    // Should not reach here on Windows
                }
                ShellType::Sh => {
                    // Should not reach here on Windows
                }
            }
        }

        debug!(
            "Persistent shell created successfully (PID: {:?})",
            child.id()
        );

        #[allow(unused_mut)]
        let mut shell = Self {
            child,
            stdin,
            stdout,
            stderr,
            session_id,
            #[cfg(windows)]
            shell_type,
            path_mapper: None,
            last_known_cwd: initial_cwd,
            #[cfg(unix)]
            _app_exit_watch: app_exit_watch,
        };

        #[cfg(windows)]
        {
            // Force UTF-8 (no BOM) for console I/O and native-command pipes.
            // `$OutputEncoding` is what PowerShell 5.1 uses when piping to python.
            let _ = shell
                .execute(crate::utils::powershell_encoding::SET_UTF8_NO_BOM)
                .await?;
        }

        shell.open_stderr_marker_fd().await?;

        if crate::mcp::builtin::workspace::utils::get_shell_runtime_bootstrap_enabled().await {
            shell.apply_runtime_bootstrap().await;
        }
        shell.install_sudo_shims().await;

        Ok(shell)
    }

    pub async fn from_spawned(session_id: String, spawned_shell: SpawnedShell) -> Result<Self> {
        let mut child = spawned_shell.child;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("Spawned shell missing stdin pipe"))?;
        let stdout = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| anyhow::anyhow!("Spawned shell missing stdout pipe"))?,
        );
        let stderr = BufReader::new(
            child
                .stderr
                .take()
                .ok_or_else(|| anyhow::anyhow!("Spawned shell missing stderr pipe"))?,
        );

        debug!(
            "Persistent shell created successfully (PID: {:?}, cwd: {})",
            child.id(),
            spawned_shell.initial_cwd
        );

        #[allow(unused_mut)]
        let mut shell = Self {
            child,
            stdin,
            stdout,
            stderr,
            session_id,
            #[cfg(windows)]
            shell_type: spawned_shell.shell_type,
            path_mapper: Some(spawned_shell.path_mapper),
            last_known_cwd: spawned_shell.initial_cwd,
            // Docker / from_spawned shells: group-kill of the client would not
            // reach container processes (S1.2 / follow-up).
            #[cfg(unix)]
            _app_exit_watch: None,
        };

        shell.open_stderr_marker_fd().await?;

        if crate::mcp::builtin::workspace::utils::get_shell_runtime_bootstrap_enabled().await {
            shell.apply_runtime_bootstrap().await;
        }
        shell.install_sudo_shims().await;

        Ok(shell)
    }

    /// Get current working directory of the shell
    pub fn get_cwd(&self) -> &str {
        &self.last_known_cwd
    }

    /// Moves the shell to `dir`, for example the directory of a shell that was restarted.
    pub async fn change_directory(&mut self, dir: &str) -> Result<()> {
        let command = if self.uses_host_powershell_protocol() {
            format!("Set-Location -LiteralPath '{}'", dir.replace('\'', "''"))
        } else {
            format!("cd -- '{}'", dir.replace('\'', r"'\''"))
        };
        let (_, stderr, exit_code, _) = self.execute(&command).await?;
        if exit_code != 0 {
            return Err(anyhow::anyhow!(
                "Failed to restore working directory {dir}: {}",
                stderr.trim()
            ));
        }
        Ok(())
    }

    pub fn path_mapper(&self) -> Option<&PathMappingLayer> {
        self.path_mapper.as_ref()
    }

    /// Whether command framing should use host PowerShell syntax.
    ///
    /// Key off the *shell dialect*, not the host OS: Docker attach on Windows
    /// hosts still runs bash/sh inside the Linux container.
    pub(crate) fn uses_host_powershell_protocol(&self) -> bool {
        #[cfg(windows)]
        {
            matches!(self.shell_type, ShellType::PowerShell)
        }
        #[cfg(unix)]
        {
            false
        }
    }

    /// Dup the shell's original stderr onto a private fd 3, before any command
    /// runs. Each command emits its stderr end marker there (see
    /// [`STDERR_EOF_MARKER`]), so commands that redirect fd 2
    /// (`exec 2>/dev/null`, `exec 2>&1`) cannot take the marker out of the
    /// reader's pipe (#2881). Host PowerShell needs no fd: its marker goes to
    /// the process stderr handle via `[Console]::Error`.
    async fn open_stderr_marker_fd(&mut self) -> Result<()> {
        if self.uses_host_powershell_protocol() {
            return Ok(());
        }
        self.stdin.write_all(b"exec 3>&2\n").await?;
        self.stdin.flush().await?;
        Ok(())
    }

    /// Execute a command in the persistent shell
    ///
    /// # Arguments
    ///
    /// * `command` - Shell command to execute
    ///
    /// # Returns
    ///
    /// Tuple of (stdout, stderr, exit_code, cwd)
    ///
    /// # Algorithm
    ///
    /// 1. Send command + newline
    /// 2. Send unique sentinel marker
    /// 3. Send CWD capture command
    /// 4. Send exit code capture command + stderr end marker
    /// 5. Read stdout to the sentinel/exit code and stderr to its end marker
    /// 6. Parse exit code and CWD
    /// 7. Return collected output
    pub async fn execute(&mut self, command: &str) -> Result<(String, String, i32, String)> {
        let sentinel = generate_sentinel();

        // Command text can hold a pasted secret, so only its size is logged.
        debug!(
            "Executing command in session {} ({} bytes)",
            self.session_id,
            command.len()
        );

        if self.uses_host_powershell_protocol() {
            self.write_powershell_framed_command(command, &sentinel)
                .await?;
        } else {
            // Bash/sh protocol — also used for Docker containers spawned from Windows hosts.
            // Wrap in group with /dev/null redirection to prevent stdin consumption.
            // Use { ...; } to preserve side effects like 'cd' or 'export'.
            // Multiple lines handle comments in command safely.
            self.stdin.write_all(b"{\n").await?;
            self.stdin.write_all(command.as_bytes()).await?;
            self.stdin.write_all(b"\n} < /dev/null\n").await?;

            // Capture exit code BEFORE echoing sentinel (which would reset $?).
            // The stderr end marker goes to fd 3 (open_stderr_marker_fd), out
            // of reach of fd 2 redirections inside the command (#2881).
            self.stdin
                .write_all(
                    format!(
                        "__code=$?; echo '{sentinel}'; echo \"__CWD__$(pwd)\"; echo \"EXIT_CODE_$__code\"; echo '{STDERR_EOF_MARKER}{sentinel}' >&3\n"
                    )
                    .as_bytes(),
                )
                .await?;
        }

        self.stdin.flush().await?;

        self.read_until_sentinel(&sentinel).await
    }

    #[cfg(windows)]
    async fn write_powershell_framed_command(
        &mut self,
        command: &str,
        sentinel: &str,
    ) -> Result<()> {
        self.stdin
            .write_all(powershell_framed_script(command, sentinel).as_bytes())
            .await?;
        Ok(())
    }

    #[cfg(unix)]
    async fn write_powershell_framed_command(
        &mut self,
        _command: &str,
        _sentinel: &str,
    ) -> Result<()> {
        anyhow::bail!("PowerShell framing is not available on Unix hosts")
    }

    /// Read one command's output for `sentinel` from both streams and update
    /// the cached working directory from the parsed CWD line.
    async fn read_until_sentinel(
        &mut self,
        sentinel: &str,
    ) -> Result<(String, String, i32, String)> {
        let result = io_pump::read_command_output(
            &mut self.stdout,
            &mut self.stderr,
            &self.session_id,
            sentinel,
        )
        .await?;

        // Update cached CWD
        self.last_known_cwd = result.3.clone();

        Ok(result)
    }

    /// Get the session ID
    #[allow(dead_code)]
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Get the process ID if available
    pub fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    /// Terminate the shell session
    pub async fn terminate(&mut self) -> Result<()> {
        debug!("Terminating persistent shell session: {}", self.session_id);
        self.child.kill().await?;
        Ok(())
    }
}

impl Drop for PersistentShell {
    fn drop(&mut self) {
        debug!("Dropping persistent shell session: {}", self.session_id);
        // Best effort kill - ignore errors in drop
        let _ = self.child.start_kill();
    }
}

impl std::fmt::Debug for PersistentShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersistentShell")
            .field("session_id", &self.session_id)
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}
