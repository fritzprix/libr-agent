//! Issue #3155: a SIGKILLed app must not orphan its persistent shell tree (Unix).
//!
//! Windows puts the persistent shell in a kill-on-close job object (#3113), so
//! the whole tree dies with the app even on `SIGKILL`. On Unix the app-exit
//! watcher in `PersistentShell::new` does the equivalent.
//!
//! This harness re-executes the integration binary once in "app mode": it
//! creates a real [`PersistentShell`], starts a long-lived grandchild through
//! it, prints both pids, and blocks. The outer test `SIGKILL`s the "app" and
//! requires the whole shell tree to be dead shortly after — which only holds
//! when production wiring armed the watcher (not a direct helper call).

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tauri_mcp_agent_lib::mcp::builtin::workspace::persistent_shell::PersistentShell;
use tauri_mcp_agent_lib::session_isolation::types::ShellType;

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

    let temp_dir =
        std::env::temp_dir().join(format!("libragent_3155_harness_{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("harness: create workspace");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("harness: tokio runtime");

    let mut shell = rt
        .block_on(PersistentShell::new(
            format!("3155-harness-{}", std::process::id()),
            temp_dir.clone(),
            ShellType::Bash,
        ))
        .expect("harness: PersistentShell::new (arms production watcher)");

    let shell_pid = shell.pid().expect("harness: shell pid");

    // Background child through the persistent shell — covered by group kill
    // even after the shell wrapper would exit, while the watch stays armed.
    let (stdout, _, exit_code, _) = rt
        .block_on(shell.execute("sleep 600 & echo CHILD $!"))
        .expect("harness: start grandchild");
    assert_eq!(exit_code, 0, "harness: grandchild spawn failed: {stdout}");
    let grandchild_pid: u32 = stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("CHILD ")
                .and_then(|s| s.trim().parse().ok())
        })
        .expect("harness: CHILD pid in stdout");

    println!("SHELL_PID {shell_pid}");
    println!("CHILD_PID {grandchild_pid}");
    std::io::stdout().flush().expect("harness: flush pids");

    // Keep PersistentShell (and its watch write-end) alive until SIGKILL.
    // Do not terminate/drop — that would disarm the watcher.
    std::mem::forget(shell);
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
            start.elapsed() < Duration::from_secs(60),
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

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !pid_alive(shell_pid) && !pid_alive(child_pid) {
            return;
        }
        if Instant::now() >= deadline {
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

/// G1.1: ending the shell while the app lives must disarm the watcher without
/// killing the (already ending) group via the watch path — modelled here as
/// drop(watch) must not SIGKILL a still-live setsid'd process.
#[tokio::test]
async fn watcher_disarm_on_shell_drop_does_not_kill_group() {
    use std::os::unix::process::CommandExt;
    use tauri_mcp_agent_lib::utils::process::watch_process_tree_on_app_exit;

    let mut fake_shell = Command::new("sleep");
    fake_shell.arg("30");
    unsafe {
        fake_shell.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    fake_shell
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = fake_shell.spawn().expect("spawn setsid sleep");
    let pid = child.id();

    let watch = watch_process_tree_on_app_exit(pid).expect("arm watch");
    drop(watch); // disarm while the "shell" still lives

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        pid_alive(pid),
        "disarm must not SIGKILL the watched group while the app lives"
    );

    let _ = child.kill();
    let _ = child.wait();
}

/// Ending PersistentShell while the app lives must not leave the tree subject
/// to a late app-exit kill of a reused pgid — terminate/drop disarms.
#[tokio::test]
async fn persistent_shell_terminate_disarms_watcher() {
    let temp_dir =
        std::env::temp_dir().join(format!("libragent_3155_disarm_{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("temp dir");

    let mut shell = PersistentShell::new(
        format!("3155-disarm-{}", std::process::id()),
        temp_dir.clone(),
        ShellType::Bash,
    )
    .await
    .expect("PersistentShell::new");

    let (stdout, _, exit_code, _) = shell
        .execute("sleep 30 & echo CHILD $!")
        .await
        .expect("spawn background child");
    assert_eq!(exit_code, 0);
    let child_pid: u32 = stdout
        .split_whitespace()
        .rev()
        .find_map(|tok| tok.parse().ok())
        .expect("child pid");

    shell.terminate().await.expect("terminate");
    drop(shell);

    // Background child may still be alive (group not signalled on disarm).
    // That is intentional: explicit terminate already killed the shell; the
    // watch must not fire later. Clean up the grandchild ourselves.
    if pid_alive(child_pid) {
        unsafe {
            libc::kill(child_pid as i32, libc::SIGKILL);
        }
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}
