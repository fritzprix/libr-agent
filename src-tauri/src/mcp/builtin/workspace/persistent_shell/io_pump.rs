//! I/O pump for one executed command: lossy line reads and the reader loop
//! that collects stdout/stderr until both end markers arrive (#2880, #2881).

use super::framing::{STDERR_DRAIN_GRACE, STDERR_EOF_MARKER};
use anyhow::Result;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStderr, ChildStdout};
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

/// Read one command's output until BOTH streams signal command end: stdout has
/// yielded the sentinel + exit code, and stderr has yielded this command's end
/// marker. Previously this loop broke as soon as stdout's exit code arrived,
/// which dropped stderr lines still in the pipe for commands that exit in
/// milliseconds (#2880).
///
/// Returns (stdout, stderr, exit_code, cwd) as collected for `sentinel`.
pub(super) async fn read_command_output(
    stdout: &mut BufReader<ChildStdout>,
    stderr: &mut BufReader<ChildStderr>,
    session_id: &str,
    sentinel: &str,
) -> Result<(String, String, i32, String)> {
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
            result = read_line_lossy(&mut *stdout, &mut stdout_line, &mut stdout_raw_buf), if !stdout_done => {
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
                        let n = read_line_lossy(&mut *stdout, &mut metadata_line, &mut stdout_raw_buf).await?;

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

            res = read_stderr_line(stderr, &mut stderr_line, &mut stderr_raw_buf, stdout_done), if !stderr_done => {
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
                            session_id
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
            session_id, sentinel
        );
        anyhow::bail!("Sentinel not found: {sentinel}");
    }
    let stdout = stdout_lines.join("");
    let stderr = stderr_lines.join("");

    debug!(
        "Command completed (exit: {}, stdout: {} bytes, stderr: {} bytes, cwd: {})",
        exit_code,
        stdout.len(),
        stderr.len(),
        cwd
    );

    Ok((stdout, stderr, exit_code, cwd))
}
