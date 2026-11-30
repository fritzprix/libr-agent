//! Issue #3155: a SIGKILLed app must not orphan its persistent shell tree (Unix).
//!
//! Windows puts the persistent shell in a kill-on-close job object (#3113), so
//! the whole tree dies with the app even on `SIGKILL`. On Unix nothing does
//! the equivalent: the app dies and the `setsid`'d bash shell plus every
//! descendant keep running as orphans.
//!
//! This test reproduces that shape end-to-end. It re-executes the integration
//! test binary once in "app mode" (an ignored test used as a helper): the
//! helper spawns a bash shell as its own session leader with the exact
//! `pre_exec(setsid)` shape of `persistent_shell::session`, starts a
//! long-lived grandchild under it, prints both pids, and then blocks like a
//! real app would. The outer test `SIGKILL`s the "app" and requires the whole
//! shell tree to be dead shortly after — which only holds once an app-exit
//! tree watcher (the #3155 fix) is armed in the helper.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Set by the outer test when re-executing this binary as the SIGKILL victim.
const HARNESS_ENV: &str = "LIBRAGENT_3155_HARNESS";

/// Libtest path of the ignored helper test inside this integration binary.
const HARNESS_TEST: &str = "integration::unix_shell_tree_kill_tests::app_exit_harness_entry";

/// Liveness via `kill(2)` signal 0. Same contract as
/// `utils::process::process_is_alive`: `EPERM` counts as alive, `ESRCH` is
/// proof of death.
fn pid_alive(pid: u32) -> bool {
    let Ok(pid_t) = i32::try_from(pid) else {
        return false;
    };
    // Safety: kill(2) with signal 0 only checks existence and permission.
    if unsafe { libc::kill(pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[test]
#[ignore = "re-executed in app mode by unix_shell_tree_dies_with_app_sigkill"]
fn app_exit_harness_entry() {
    if std::env::var_os(HARNESS_ENV).is_none() {
        // A plain `--ignored` sweep reached us without the env flag: there is
        // no victim to play, so this is a no-op.
        return;
    }

    // Same shell shape as the production persistent shell (session.rs):
    // bash --norc --noprofile, session leader via pre_exec(setsid).
    let mut cmd = Command::new("/bin/bash");
    cmd.arg("--norc")
        .arg("--noprofile")
        .arg("-c")
        .arg("sleep 600 & echo CHILD $!; echo SHELL $$; wait");
    // SAFETY: setsid is async-signal-safe and touches no Rust state.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut shell = cmd.spawn().expect("harness: spawn bash shell");
    let shell_stdout = shell.stdout.take().expect("harness: shell stdout");

    let mut shell_pid = 0u32;
    let mut grandchild_pid = 0u32;
    for line in BufReader::new(shell_stdout).lines() {
        let line = line.expect("harness: read shell stdout");
        if let Some(pid) = line.strip_prefix("SHELL ") {
            shell_pid = pid.trim().parse().expect("harness: SHELL pid");
        } else if let Some(pid) = line.strip_prefix("CHILD ") {
            grandchild_pid = pid.trim().parse().expect("harness: CHILD pid");
        }
        if shell_pid != 0 && grandchild_pid != 0 {
            break;
        }
    }
    assert_ne!(shell_pid, 0, "harness: shell never reported its pid");
    assert_ne!(
        grandchild_pid, 0,
        "harness: shell never reported its grandchild"
    );

    // The fix under test: arm the app-exit tree watcher exactly like the
    // production persistent shell does (session.rs).
    tauri_mcp_agent_lib::utils::process::watch_process_tree_on_app_exit(shell_pid)
        .expect("harness: arm app-exit tree watcher");

    println!("SHELL_PID {shell_pid}");
    println!("CHILD_PID {grandchild_pid}");
    std::io::stdout().flush().expect("harness: flush pids");

    // Act like the app: serve the session until the OS kills us.
    let _ = shell.wait();
    std::thread::sleep(Duration::from_secs(60 * 60));
}

#[test]
fn unix_shell_tree_dies_with_app_sigkill() {
    let exe = std::env::current_exe().expect("test binary path");
    let mut harness = Command::new(&exe)
        .arg("--exact")
        .arg(HARNESS_TEST)
        .arg("--ignored")
        .arg("--nocapture")
        .env(HARNESS_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn app-mode harness");
    let harness_pid = harness.id();
    let harness_stdout = harness.stdout.take().expect("harness stdout");

    let mut shell_pid = 0u32;
    let mut child_pid = 0u32;
    let start = Instant::now();
    for line in BufReader::new(harness_stdout).lines() {
        let line = match line {
            Ok(line) => line,
            Err(err) => panic!("harness stdout failed: {err}"),
        };
        if let Some(pid) = line.strip_prefix("SHELL_PID ") {
            shell_pid = pid.trim().parse().unwrap_or(0);
        } else if let Some(pid) = line.strip_prefix("CHILD_PID ") {
            child_pid = pid.trim().parse().unwrap_or(0);
        }
        if shell_pid != 0 && child_pid != 0 {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "harness did not report its shell tree in time: {line}"
        );
    }
    assert_ne!(shell_pid, 0, "harness did not report SHELL_PID");
    assert_ne!(child_pid, 0, "harness did not report CHILD_PID");

    // The #3155 scenario: the app dies by SIGKILL with no chance to clean up.
    // Safety: SIGKILL a pid this test spawned itself.
    let rc = unsafe { libc::kill(harness_pid as i32, libc::SIGKILL) };
    assert_eq!(rc, 0, "failed to SIGKILL harness {harness_pid}");
    let _ = harness.wait();

    // The tree must die with it. Orphans are reparented to init and reaped
    // there, so poll until both pids are positively gone.
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !pid_alive(shell_pid) && !pid_alive(child_pid) {
            return;
        }
        if Instant::now() >= deadline {
            // Never leave garbage running for the CI runner.
            // Safety: the shell is its own session leader, so this negative
            // pid targets exactly the tree this test spawned.
            unsafe {
                libc::kill(-(shell_pid as i32), libc::SIGKILL);
            }
            panic!(
                "#3155 regression: 15s after SIGKILL of app {harness_pid}, \
                 shell {shell_pid} alive: {}, grandchild {child_pid} alive: {}",
                pid_alive(shell_pid),
                pid_alive(child_pid),
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}
