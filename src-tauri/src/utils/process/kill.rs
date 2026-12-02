//! Process-tree termination, signal delivery, and Unix app-exit watcher.

use std::io;
use std::process::Command;

use super::liveness::process_is_alive;
#[cfg(unix)]
use super::tree::{collect_descendant_pids, process_group_id, unix_process_group_has_members};

/// Send SIGKILL to a single PID (`pid_or_group > 0`) or a process group
/// (`pid_or_group < 0`) via `kill(2)`.
///
/// The syscall is used instead of spawning `/usr/bin/kill`: some `kill`
/// binaries accept a negative id, exit 0, and silently deliver nothing to the
/// group members (issue #2652). `kill(2)` is the kernel contract we rely on.
#[cfg(unix)]
pub(super) fn signal_kill(pid_or_group: i32) -> io::Result<()> {
    // Safety: kill(2) with a plain signal number is safe for any pid value.
    if unsafe { libc::kill(pid_or_group, libc::SIGKILL) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Keep a session leader's whole process tree alive only as long as this
/// process lives (issue #3155, Unix counterpart of the Windows kill-on-close
/// job object from #3113).
///
/// Without this, an app killed with `SIGKILL` — which runs no cleanup code —
/// orphans its `setsid`'d persistent shells and every child they spawned.
///
/// Mechanism: `std::io::pipe()` creates the pipe; on Linux both ends are
/// close-on-exec atomically via `pipe2(O_CLOEXEC)`. On macOS / Apple targets
/// the standard library still does `pipe()` then sets close-on-exec on each
/// end (`library/std/src/sys/pal/unix/pipe.rs`), so a short non-atomic gap
/// remains there.
///
/// A detached `/bin/bash` watcher (works on macOS bash 3.2 and bash 4+) polls:
/// - `kill -0 -<pgid>` — group empty → exit (self-disarm, no kill);
/// - a background `cat` on the pipe — when it exits, stdin hit EOF (app death,
///   including `SIGKILL`) → `SIGKILL` the group.
///   EOF is observed via `cat`'s lifetime, not `read -t` status codes (bash 4
///   returns >128 on timeout; macOS `/bin/bash` 3.2 does not).
///
/// Drop hands the write end and `Child` to a short-lived reaper thread: it
/// keeps the pipe open, `wait`s the watcher (reaps it), then closes the fd.
/// App `SIGKILL` kills that thread with the process; the OS closes the write
/// end and the watcher still sees EOF. A reused pgid is never signalled after
/// the group is gone, and no watcher zombie or write fd accumulates.
///
/// The shell must be its own session/group leader (persistent shells
/// `pre_exec(setsid)`), so `-shell_pid` reaches every descendant without
/// touching this process's own group.
///
/// Accepted limitations for the local-session use case:
/// - A descendant that detaches with its own `setsid` escapes the group kill
///   (the same escape class as the Windows job-object boundary).
/// - Between app death and the group signal the pgid could theoretically be
///   reused by an unrelated group — a race of the same rare class the Windows
///   job-object approach carries.
///
/// Windows gets this from the kill-on-close job object instead (#3113), so
/// this type only exists on Unix.
#[cfg(unix)]
pub struct ProcessTreeAppExitWatch {
    watcher_pid: u32,
    /// Held until the reaper thread finishes (or leaked if the reaper cannot start).
    _write_end: Option<std::io::PipeWriter>,
    /// Reaped by the drop reaper thread once the watcher exits.
    watcher: Option<std::process::Child>,
}

#[cfg(unix)]
impl ProcessTreeAppExitWatch {
    /// Pid of the detached watcher (for tests that assert self-disarm).
    pub fn watcher_pid(&self) -> u32 {
        self.watcher_pid
    }
}

#[cfg(unix)]
impl Drop for ProcessTreeAppExitWatch {
    fn drop(&mut self) {
        let Some(write_end) = self._write_end.take() else {
            return;
        };
        let Some(watcher) = self.watcher.take() else {
            // Keep the pipe open for the process lifetime if the child is gone.
            std::mem::forget(write_end);
            return;
        };

        // Reaper owns pipe + child: wait (reap) then close. Must not drop the
        // write end early — that would look like app death and SIGKILL the group.
        let held = std::sync::Arc::new(std::sync::Mutex::new(Some((write_end, watcher))));
        let for_thread = std::sync::Arc::clone(&held);
        match std::thread::Builder::new()
            .name("shell-tree-watch-reaper".into())
            .spawn(move || {
                let Some((write_end, mut watcher)) =
                    for_thread.lock().unwrap_or_else(|e| e.into_inner()).take()
                else {
                    return;
                };
                let _ = watcher.wait();
                drop(write_end);
            }) {
            Ok(_) => {}
            Err(_) => {
                // Cannot spawn: stay armed for the process lifetime (no early kill).
                std::mem::forget(held);
            }
        }
    }
}

/// Arm an app-exit tree watcher for `shell_pid`. Drop starts a reaper that
/// waits for the watcher to self-disarm (or kill-on-EOF) and then closes the fd.
#[cfg(unix)]
pub fn watch_process_tree_on_app_exit(shell_pid: u32) -> io::Result<ProcessTreeAppExitWatch> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    if shell_pid <= 1 {
        return Err(io::Error::other(format!(
            "refusing to watch protected process {shell_pid}"
        )));
    }

    // Linux: pipe2(O_CLOEXEC) is atomic. macOS: std still has a pipe()+fcntl
    // gap on each end (see struct docs); we accept that platform limitation.
    let (reader, write_end) = std::io::pipe()?;

    // Portable across macOS bash 3.2 and bash 4+: `cat` exits on pipe EOF
    // (app death); `kill -0 -<pgid>` is empty-group detection without ps/awk.
    // Do not use `read -t` status (>128 is bash 4+ only).
    // `cat` must get the pipe explicitly: without job control bash gives a
    // background command /dev/null as stdin, so a bare `cat &` would hit EOF
    // at once and be misread as app death, SIGKILLing a healthy group
    // (#3156 G4.1). `exec 3<&0` pins the pipe read end to fd 3 first.
    let script = format!(
        r#"
shell_pid={shell_pid}
exec 3<&0
cat <&3 >/dev/null &
cat_pid=$!
while kill -0 -"$shell_pid" 2>/dev/null; do
  if ! kill -0 "$cat_pid" 2>/dev/null; then
    kill -9 -"$shell_pid" 2>/dev/null
    exit 0
  fi
  sleep 1
done
kill "$cat_pid" 2>/dev/null
wait "$cat_pid" 2>/dev/null
exit 0
"#
    );

    let mut cmd = Command::new("/bin/bash");
    cmd.arg("-c").arg(script);
    cmd.stdin(Stdio::from(reader))
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid is async-signal-safe and touches no Rust state. It
    // detaches the watcher so a later shell-group kill cannot reach us.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let watcher = cmd.spawn()?;
    let watcher_pid = watcher.id();
    Ok(ProcessTreeAppExitWatch {
        watcher_pid,
        _write_end: Some(write_end),
        watcher: Some(watcher),
    })
}

/// Kill a process and its descendants when the process is its own group leader.
///
/// A negative PID is only passed to `kill` after confirming that the process
/// group ID equals the target PID. This preserves tree-kill behavior for
/// isolated commands while avoiding collateral damage to an inherited group.
///
/// On Unix, after the process-group signal we also walk `/proc` PPID ancestry and
/// SIGKILL any remaining descendants. Chromium often leaves the original process
/// group; group-only kill then leaves the browser alive while the sidecar parent
/// is already gone.
///
/// On Windows, `taskkill /T` includes descendants in the target process tree.
/// Callers must provide a session-owned PID; detached processes outside that
/// tree are not guaranteed to be reachable by this function.
pub(crate) fn force_kill_process_tree(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    if pid <= 1 {
        return Err(io::Error::other(format!(
            "refusing to kill protected process {pid}"
        )));
    }

    #[cfg(windows)]
    if pid <= 4 {
        return Ok(());
    }

    if !process_is_alive(pid)? {
        #[cfg(unix)]
        {
            // Issue #2652: when the root died before this call — a concurrent
            // killer reaped the wrapper first, or it was killed externally —
            // its descendants are invisible to the PPID walk: they have been
            // reparented elsewhere but still share the dead leader's PGID.
            // Sweep that group so a late terminate still removes owned children.
            if unix_process_group_has_members(pid) {
                let _ = signal_kill(-(pid as i32));
            }
        }
        return Ok(());
    }

    #[cfg(unix)]
    {
        // Snapshot descendants before signalling so we still know what to reap
        // after the root/group disappears.
        let descendants = collect_descendant_pids(pid);

        if let Some(group_id) = process_group_id(pid) {
            if group_id == pid {
                let _ = signal_kill(-(pid as i32));
            }
        }

        // Children first, then the root — covers Chromium helpers that left the
        // process group (and any survivors after the group signal).
        for child_pid in descendants.into_iter().rev() {
            if process_is_alive(child_pid).unwrap_or(false) {
                let _ = signal_kill(child_pid as i32);
            }
        }

        if process_is_alive(pid)? {
            if let Err(err) = signal_kill(pid as i32) {
                // ESRCH just means the target exited concurrently with us.
                if err.raw_os_error() != Some(libc::ESRCH) && process_is_alive(pid)? {
                    return Err(io::Error::other(format!(
                        "failed to kill process {pid}: {err}"
                    )));
                }
            }
        }

        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid.to_string(), "/T", "/F"]);
        crate::utils::env::apply_isolated_env(&mut command);
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        let output = command.output()?;
        if output.status.success() || !process_is_alive(pid)? {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "failed to kill process {pid}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Kill only the supplied process.
///
/// Persistent shells are not allowed to rely on process-group ownership during
/// cleanup because they may have been created by a caller with an inherited
/// process group. Killing a negative PID in that situation can terminate the
/// caller, the test runner, or the desktop session.
///
/// Since #3113 every production cleanup path kills the whole process tree
/// (`force_kill_process_tree`), so this single-process variant is kept only
/// for tests that need to reap a wrapper without its descendants.
#[cfg(test)]
pub(crate) fn force_kill_process(pid: u32) -> io::Result<()> {
    #[cfg(unix)]
    if pid <= 1 {
        return Err(io::Error::other(format!(
            "refusing to kill protected process {pid}"
        )));
    }

    #[cfg(windows)]
    if pid <= 4 {
        return Err(io::Error::other(format!(
            "refusing to kill protected process {pid}"
        )));
    }

    if !process_is_alive(pid)? {
        return Ok(());
    }

    #[cfg(unix)]
    {
        // `kill(2)` instead of spawning `/usr/bin/kill -KILL`: the child
        // inherited our stderr and leaked shell errors for pids that died
        // concurrently (#2882). `signal_kill` already uses the syscall.
        if let Err(err) = signal_kill(pid as i32) {
            // ESRCH: the target exited concurrently with us — already gone.
            if err.raw_os_error() != Some(libc::ESRCH) && process_is_alive(pid)? {
                return Err(io::Error::other(format!(
                    "failed to kill process {pid}: {err}"
                )));
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;

        let mut command = Command::new("taskkill");
        command.args(["/PID", &pid.to_string(), "/F"]);
        crate::utils::env::apply_isolated_env(&mut command);
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        let output = command.output()?;
        if output.status.success() || !process_is_alive(pid)? {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "failed to kill process {pid}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}
