//! Command framing: sentinel generation and the PowerShell script that frames
//! one command (#2706, #2805, #2880, #2881).

use base64::engine::general_purpose;
use base64::Engine;
use std::time::Duration;

/// Generate unique sentinel marker for command completion detection
/// Builds the PowerShell text sent for one command: the command itself, then the
/// sentinel, the working directory, and the exit code lines `read_until_sentinel`
/// parses.
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn powershell_framed_script(command: &str, sentinel: &str) -> String {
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

pub(super) fn generate_sentinel() -> String {
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("STDIO_SENTINEL_{id}")
}

/// Prefix of the per-command end marker written to stderr, followed by the
/// command's own sentinel. The reader drains stderr up to this marker so
/// stderr still in the pipe when a fast command exits is never dropped
/// (#2880). The marker travels on fd 3 — a dup of the original stderr made at
/// shell setup — so user redirections of fd 2 (`exec 2>/dev/null`) cannot take
/// it out of the reader's pipe, and the sentinel suffix keeps a stale marker
/// from closing a later command's drain (#2881).
pub(super) const STDERR_EOF_MARKER: &str = "__STDERR_EOF__";

/// Upper bound for the stderr marker wait once stdout has completed. The
/// marker follows the exit-code line immediately, so this only elapses when
/// the marker is genuinely lost (fd 3 redirected or closed by the user, or
/// `[Console]::Error` rebound); then stderr is treated as drained instead of
/// hanging the session forever (#2881).
pub(super) const STDERR_DRAIN_GRACE: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests {
    use super::*;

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
}
