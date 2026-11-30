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
use anyhow::Result;
use base64::engine::general_purpose;
use base64::Engine;

use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::secrets::SecretMap;
use crate::session_isolation::{PathMappingLayer, ShellType, SpawnedShell};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tracing::{debug, warn};

/// Read a line from BufReader with lossy UTF-8 conversion
///
/// This handles PowerShell error messages that may contain non-UTF8 characters
/// (e.g., Windows CP949 encoding for Korean error messages).
///
/// # Arguments
/// * `reader` - The async reader
/// * `buf` - The string buffer to store the decoded line
/// * `raw_buf` - The raw byte buffer to store read bytes (must be preserved across calls for cancellation safety)
async fn read_line_lossy<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut String,
    raw_buf: &mut Vec<u8>,
) -> Result<usize> {
    buf.clear();
    // We append to raw_buf. If this future is cancelled, raw_buf preserves the partial read.
    let n = reader.read_until(b'\n', raw_buf).await?;

    if !raw_buf.is_empty() {
        // Convert to String with lossy UTF-8 (replaces invalid bytes with )
        let line = String::from_utf8_lossy(raw_buf);
        buf.push_str(&line);
        raw_buf.clear();
    }

    Ok(n)
}

/// Generate unique sentinel marker for command completion detection
/// Builds the PowerShell text sent for one command: the command itself, then the
/// sentinel, the working directory, and the exit code lines `read_until_sentinel`
/// parses.
#[cfg_attr(not(windows), allow(dead_code))]
fn powershell_framed_script(command: &str, sentinel: &str) -> String {
    // Base64 keeps non-ASCII text (for example Korean) intact regardless of the
    // console code page. Invoke-Expression runs the decoded string.
    let encoded = general_purpose::STANDARD.encode(command);
    let mut script = String::new();

    // `$LASTEXITCODE` is set only by native programs and keeps its value across
    // commands. Without this reset, one `python ...; exit 2` made every later
    // cmdlet-only command (even `echo hello`) report exit 2 (#2706).
    script.push_str("$global:LASTEXITCODE = 0\n");
    script.push_str(crate::utils::powershell_exit::ERROR_COUNT_BEFORE);
    script.push('\n');
    script.push_str(&format!(
        "Invoke-Expression ([System.Text.Encoding]::UTF8.GetString([System.Convert]::FromBase64String('{encoded}')))\n"
    ));
    // Capture before any Write-Output so `$Error` / `$LASTEXITCODE` are not clobbered (#2805).
    script.push_str(crate::utils::powershell_exit::CAPTURE_AND_ASSIGN_EXIT);
    script.push('\n');
    script.push_str(&format!("Write-Output '{sentinel}'\n"));
    script.push_str("Write-Output \"__CWD__$((Get-Location).Path)\"\n");
    script.push_str("Write-Output \"EXIT_CODE_$__libr_exit\"\n");
    // Written straight to the process stderr handle via [Console]::Error (not
    // the PowerShell error stream), so redirections inside the command cannot
    // take the marker away; a rebound [Console]::Error is caught by the
    // bounded drain grace. The sentinel suffix matches it to this command
    // only (#2881).
    script.push_str(&format!(
        "[Console]::Error.WriteLine(\"{STDERR_EOF_MARKER}{sentinel}\")\n"
    ));
    script
}

fn generate_sentinel() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("STDIO_SENTINEL_{id}")
}

/// Prefix of the per-command end marker written to stderr, followed by the
/// command's own sentinel. The reader drains stderr up to this marker so
/// stderr still in the pipe when a fast command exits is never dropped
/// (#2880). The marker travels on fd 3 — a dup of the original stderr made at
/// shell setup — so user redirections of fd 2 (`exec 2>/dev/null`) cannot take
/// it out of the reader's pipe, and the sentinel suffix keeps a stale marker
/// from closing a later command's drain (#2881).
const STDERR_EOF_MARKER: &str = "__STDERR_EOF__";

/// Upper bound for the stderr marker wait once stdout has completed. The
/// marker follows the exit-code line immediately, so this only elapses when
/// the marker is genuinely lost (fd 3 redirected or closed by the user, or
/// `[Console]::Error` rebound); then stderr is treated as drained instead of
/// hanging the session forever (#2881).
const STDERR_DRAIN_GRACE: Duration = Duration::from_secs(2);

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
    /// Unix #3155: dropped (disarmed) when this shell ends while the app lives.
    /// Kept last so field-drop order closes the watch after `child` teardown
    /// begins in [`Drop`].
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
        #[cfg_attr(unix, allow(unused_variables))] shell_type: ShellType,
        secrets: &SecretMap,
    ) -> Result<Self> {
        #[cfg(unix)]
        let mut cmd = {
            // Verify bash exists using the shared utility
            if !crate::utils::platform::command_exists("bash") {
                return Err(anyhow::anyhow!(
                    "Bash shell not found. Please install bash to use persistent shell features."
                ));
            }
            Command::new("bash")
        };

        #[cfg(windows)]
        let mut cmd = match shell_type {
            ShellType::PowerShell => {
                let mut c = Command::new("powershell.exe");
                c.arg("-NoProfile");
                c.arg("-NoLogo");
                c.arg("-NonInteractive"); // Critical: removes prompts and echo
                c.creation_flags(0x08000000); // CREATE_NO_WINDOW
                debug!("Creating persistent PowerShell session for: {}", session_id);
                c
            }
            ShellType::Bash => {
                return Err(anyhow::anyhow!(
                    "Bash shell type is not supported on Windows"
                ));
            }
            ShellType::Sh => {
                return Err(anyhow::anyhow!("sh shell type is not supported on Windows"));
            }
        };

        // Apply environment isolation to prevent leaking host secrets
        // We do this BEFORE platform-specific environment adjustments (like Unix PATH fix)
        // to ensure whitelisted variables are isolated but specialized ones are preserved.
        apply_shell_env(&mut cmd, secrets, crate::utils::env::get_isolated_env());

        #[cfg(unix)]
        {
            cmd.arg("--norc");
            cmd.arg("--noprofile");

            // Fix: Add ~/.local/bin to PATH as it's often missing in non-interactive shells
            // This is critical for pip installed binaries
            if let Ok(home) = std::env::var("HOME") {
                let local_bin = PathBuf::from(home).join(".local").join("bin");
                let local_bin_str = local_bin.to_string_lossy();

                let path_os = crate::utils::env::get_effective_path_os();
                if !path_os.is_empty() {
                    let path_lossy = path_os.to_string_lossy();
                    if !path_lossy.contains(local_bin_str.as_ref()) {
                        // Prepend to prioritize local binaries using standard path manipulation
                        let mut paths = std::env::split_paths(&path_os).collect::<Vec<_>>();
                        paths.insert(0, local_bin.clone());
                        if let Ok(new_path) = std::env::join_paths(paths) {
                            cmd.env("PATH", new_path);
                        }
                    }
                } else {
                    cmd.env("PATH", &local_bin);
                }
            }

            // A new session with no controlling terminal: sudo cannot open
            // /dev/tty and wait on a prompt that nobody can answer.
            // SAFETY: setsid is async-signal-safe and touches no Rust state.
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }

            debug!("Creating persistent bash shell for session: {}", session_id);
        }

        // Set working directory to workspace
        cmd.current_dir(&workspace_path);

        let initial_cwd = workspace_path.to_string_lossy().to_string();
        debug!(
            "Setting persistent shell working directory to: {}",
            initial_cwd
        );

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn()?;

        // Windows #3113: put the shell in a kill-on-close job so its whole tree
        // dies with the app process, even if no explicit cleanup runs.
        // `Child::id()` is None only for a reaped child, which cannot happen here.
        #[cfg(windows)]
        if let Some(pid) = child.id() {
            kill_on_close_job::assign_process(pid);
        }

        // Unix #3155: job-object equivalent. Hold the watch handle for the
        // life of this shell; drop disarms without signalling a reused pgid.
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

    /// Read one stderr line. Once stdout has completed, the read is bounded by
    /// [`STDERR_DRAIN_GRACE`] so a lost end marker can never hang the session
    /// (#2881); before that the command may still be running and the read
    /// waits unbounded. `Ok(Err(_))` carries a stream error; `Err(_)` means the
    /// grace elapsed without any line arriving.
    async fn read_stderr_line(
        stderr: &mut BufReader<ChildStderr>,
        line: &mut String,
        raw_buf: &mut Vec<u8>,
        bounded: bool,
    ) -> std::result::Result<Result<usize>, tokio::time::error::Elapsed> {
        if bounded {
            tokio::time::timeout(STDERR_DRAIN_GRACE, read_line_lossy(stderr, line, raw_buf)).await
        } else {
            Ok(read_line_lossy(stderr, line, raw_buf).await)
        }
    }

    async fn read_until_sentinel(
        &mut self,
        sentinel: &str,
    ) -> Result<(String, String, i32, String)> {
        // Read output until BOTH streams signal command end: stdout has yielded
        // the sentinel + exit code, and stderr has yielded this command's end
        // marker. Previously this loop broke as soon as stdout's exit code
        // arrived, which dropped stderr lines still in the pipe for commands
        // that exit in milliseconds (#2880).
        let stderr_marker = format!("{STDERR_EOF_MARKER}{sentinel}");
        let mut stdout_lines = Vec::new();
        let mut stderr_lines = Vec::new();
        let mut found_sentinel = false;
        let mut exit_code = 0;
        let mut cwd = String::new();
        let mut stdout_done = false;
        let mut stderr_done = false;

        // Raw buffers for cancellation safety
        let mut stdout_raw_buf = Vec::new();
        let mut stderr_raw_buf = Vec::new();

        loop {
            if stdout_done && stderr_done {
                break;
            }

            let mut stdout_line = String::new();
            let mut stderr_line = String::new();

            tokio::select! {
                result = read_line_lossy(&mut self.stdout, &mut stdout_line, &mut stdout_raw_buf), if !stdout_done => {
                    let n = result?;
                    if n == 0 && stdout_line.is_empty() { break; } // EOF

                    // Skip PowerShell prompts (lines starting with "PS ")
                    if stdout_line.trim_start().starts_with("PS ") {
                        continue;
                    }

                    // Check for sentinel
                    let trimmed_line = stdout_line.trim_end();
                    if trimmed_line.ends_with(sentinel) {
                        found_sentinel = true;

                        // Extract content before sentinel if any
                        let content_len = trimmed_line.len() - sentinel.len();
                        if content_len > 0 {
                            let content = &trimmed_line[..content_len];
                            stdout_lines.push(content.to_string());
                        }

                        // Next lines should be CWD and exit code
                        let mut metadata_line = String::new();
                        let mut captured_code = false;

                        // We need to loop because sometimes there might be empty lines
                        loop {
                            metadata_line.clear();
                            // We reuse stdout_raw_buf here, it should be empty after previous read_line_lossy
                            let n = read_line_lossy(&mut self.stdout, &mut metadata_line, &mut stdout_raw_buf).await?;

                            // EOF before the exit code: stop reading metadata; the
                            // stderr arm below still runs to completion.
                            if n == 0 && metadata_line.is_empty() { break; }

                            // Skip prompts
                            if metadata_line.trim_start().starts_with("PS ") {
                                continue;
                            }

                            let clean_line = metadata_line.trim();
                            if clean_line.is_empty() {
                                continue;
                            }

                            if let Some(cwd_str) = clean_line.strip_prefix("__CWD__") {
                                cwd = cwd_str.to_string();
                            } else if let Some(code_str) = clean_line.strip_prefix("EXIT_CODE_") {
                                // Unreadable codes are errors, not success (#2805).
                                exit_code = code_str.parse().unwrap_or(-1);
                                captured_code = true;
                            }

                            // Break if we have both (or sufficient attempts made and we found at least exit code)
                            if captured_code {
                                break;
                            }
                        }

                        stdout_done = true;
                        continue;
                    }

                    // Skip leaked metadata if they appear in wrong order (defensive)
                    if stdout_line.trim().starts_with("EXIT_CODE_") || stdout_line.trim().starts_with("__CWD__") {
                        continue;
                    }

                    stdout_lines.push(stdout_line);
                }

                res = Self::read_stderr_line(&mut self.stderr, &mut stderr_line, &mut stderr_raw_buf, stdout_done), if !stderr_done => {
                    let n = match res {
                        Ok(inner) => inner?,
                        Err(_elapsed) => {
                            // The marker follows the exit-code line immediately,
                            // so the grace only elapses when it is genuinely
                            // lost (fd 3 redirected/closed, [Console]::Error
                            // rebound). Return with what we have rather than
                            // hanging the session forever (#2881).
                            warn!(
                                "Stderr end marker not seen for session {} within the drain grace; treating stderr as drained",
                                self.session_id
                            );
                            stderr_done = true;
                            continue;
                        }
                    };
                    if n == 0 && stderr_line.is_empty() {
                        // Stderr closed without the marker (e.g. container
                        // attach streams): treat stderr as drained and keep
                        // reading stdout; do not busy-spin on the EOF arm.
                        stderr_done = true;
                        continue;
                    }

                    // The shell echoes the marker to its private fd 3 (a dup of
                    // the original stderr) after the command's own stderr has
                    // been written, so reaching it means stderr is fully
                    // drained for this command (#2880).
                    let trimmed_line = stderr_line.trim_end();
                    if trimmed_line.ends_with(&stderr_marker) {
                        let content_len = trimmed_line.len() - stderr_marker.len();
                        if content_len > 0 {
                            let content = &trimmed_line[..content_len];
                            stderr_lines.push(content.to_string());
                        }
                        stderr_done = true;
                        continue;
                    }

                    stderr_lines.push(stderr_line);
                }
            }
        }

        if !found_sentinel {
            warn!(
                "Sentinel not found for session {}: {}",
                self.session_id, sentinel
            );
            anyhow::bail!("Sentinel not found: {sentinel}");
        }
        let stdout = stdout_lines.join("");
        let stderr = stderr_lines.join("");

        // Update cached CWD
        self.last_known_cwd = cwd.clone();

        debug!(
            "Command completed (exit: {}, stdout: {} bytes, stderr: {} bytes, cwd: {})",
            exit_code,
            stdout.len(),
            stderr.len(),
            cwd
        );

        Ok((stdout, stderr, exit_code, cwd))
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

/// Clears the host environment, then sets secrets before the app's own variables,
/// so a secret can never override a variable the app sets.
fn apply_shell_env(cmd: &mut Command, secrets: &SecretMap, app_env: Vec<(String, String)>) {
    cmd.env_clear();
    cmd.envs(secrets);
    cmd.envs(app_env);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    /// #2706 / #2805: reset `$LASTEXITCODE`, clear `$Error`, run the command,
    /// capture exit before any `Write-Output`, then emit sentinel / cwd / code.
    #[test]
    fn powershell_frame_resets_the_exit_code_before_the_command() {
        let script = powershell_framed_script("Write-Output hello", "SENTINEL_1");
        let lines: Vec<&str> = script.lines().collect();

        assert_eq!(lines.len(), 8, "{script}");
        assert_eq!(lines[0], "$global:LASTEXITCODE = 0");
        assert_eq!(lines[1], "$Error.Clear()");
        assert!(lines[2].starts_with("Invoke-Expression "), "{script}");
        assert!(lines[3].contains("NativeCommandError"), "{script}");
        assert!(lines[3].contains("$__libr_lec = $LASTEXITCODE"), "{script}");
        assert_eq!(lines[4], "Write-Output 'SENTINEL_1'");
        assert!(lines[5].contains("__CWD__"), "{script}");
        assert_eq!(lines[6], "Write-Output \"EXIT_CODE_$__libr_exit\"");
        // #2880: the stderr end marker closes the stderr drain after the command.
        // The end marker carries this command's sentinel (#2881).
        assert_eq!(
            lines[7],
            "[Console]::Error.WriteLine(\"__STDERR_EOF__SENTINEL_1\")"
        );
        // The command travels Base64-encoded, never as raw text.
        assert!(!script.contains("Write-Output hello"), "{script}");
        assert!(script.ends_with('\n'));
    }

    #[test]
    fn app_variables_win_over_secrets_with_the_same_name() {
        let mut cmd = Command::new("shell");
        let secrets = SecretMap::from([
            ("APP_VAR".to_string(), "from-secret".to_string()),
            ("API_TOKEN".to_string(), "t0ken".to_string()),
        ]);
        apply_shell_env(
            &mut cmd,
            &secrets,
            vec![("APP_VAR".to_string(), "from-app".to_string())],
        );
        let envs: Vec<_> = cmd.as_std().get_envs().collect();
        let value_of = |key: &str| {
            envs.iter()
                .find(|(k, _)| *k == OsStr::new(key))
                .and_then(|(_, v)| *v)
        };
        assert_eq!(value_of("APP_VAR"), Some(OsStr::new("from-app")));
        assert_eq!(value_of("API_TOKEN"), Some(OsStr::new("t0ken")));
    }
}

/// Windows #3113: safety net so persistent-shell children cannot outlive the
/// app. Each spawned shell is assigned to a single app-wide job object created
/// with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; the OS then kills the shell and
/// every process in its tree when the last job handle closes — which happens
/// automatically when this app process exits, even on a crash. The handle is
/// deliberately never closed while the app runs (closing it would kill every
/// shell at once). Explicit kills still go through
/// `crate::utils::process::force_kill_process_tree`; failures here are
/// warn-only and never block shell creation.
#[cfg(windows)]
mod kill_on_close_job {
    use std::sync::OnceLock;
    use tracing::warn;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    struct JobHandle(HANDLE);
    // SAFETY: the handle is a process-wide kernel handle that stays valid for the
    // life of the process, and every use (`AssignProcessToJobObject`, plus the
    // implicit close when the last handle goes away) is a thread-safe Win32 call.
    // `JOB` is a `OnceLock`, so the value is moved into it once and only read
    // afterwards, which is why moving it between threads is sound too.
    unsafe impl Send for JobHandle {}
    // SAFETY: see above; `&JobHandle` is only used for AssignProcessToJobObject.
    unsafe impl Sync for JobHandle {}

    static JOB: OnceLock<Option<JobHandle>> = OnceLock::new();

    fn job() -> Option<&'static JobHandle> {
        JOB.get_or_init(|| unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                warn!(
                    "CreateJobObjectW failed for persistent-shell job: {}",
                    std::io::Error::last_os_error()
                );
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                warn!(
                    "SetInformationJobObject(KILL_ON_JOB_CLOSE) failed: {}",
                    std::io::Error::last_os_error()
                );
                windows_sys::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(JobHandle(handle))
        })
        .as_ref()
    }

    pub(super) fn assign_process(pid: u32) {
        let Some(job) = job() else {
            warn!("Persistent shell PID {pid} is not covered by a kill-on-close job");
            return;
        };
        unsafe {
            // A fresh handle with the access rights assignment requires; the
            // tokio child handle's access rights are not guaranteed.
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                warn!(
                    "OpenProcess failed for persistent shell PID {pid}: {}",
                    std::io::Error::last_os_error()
                );
                return;
            }
            let ok = AssignProcessToJobObject(job.0, process);
            windows_sys::Win32::Foundation::CloseHandle(process);
            if ok == 0 {
                warn!(
                    "AssignProcessToJobObject failed for persistent shell PID {pid}: {}",
                    std::io::Error::last_os_error()
                );
            }
        }
    }
}
