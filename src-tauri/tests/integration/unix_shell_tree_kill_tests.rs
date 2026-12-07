//! Issue #3155: a SIGKILLed app must not orphan its persistent shell tree (Unix).
//!
//! Windows puts the persistent shell in a kill-on-close job object (#3113).
//! On Unix the app-exit watcher in `PersistentShell::new` does the equivalent.
//!
//! Harnesses re-execute this integration binary in "app mode", then the outer
//! test `SIGKILL`s that process and requires the shell tree to die.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tauri_mcp_agent_lib::mcp::builtin::workspace::persistent_shell::PersistentShell;
use tauri_mcp_agent_lib::session_isolation::types::ShellType;

const HARNESS_ENV: &str = "LIBRAGENT_3155_HARNESS";
const HARNESS_MODE_TREE: &str = "tree";
const HARNESS_MODE_AFTER_SHELL_DROP: &str = "after-shell-drop";

const HARNESS_TEST: &str = "integration::unix_shell_tree_kill_tests::app_exit_harness_entry";

fn pid_alive(pid: u32) -> bool {
    let Ok(pid_t) = i32::try_from(pid) else {
        return false;
    };
    if unsafe { libc::kill(pid_t, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

fn parse_child_pid(stdout: &str) -> u32 {
    stdout
        .lines()
        .find_map(|line| {
            line.strip_prefix("CHILD ")
                .and_then(|s| s.trim().parse().ok())
        })
        .expect("CHILD pid in stdout")
}

#[test]
#[ignore = "re-executed in app mode by outer SIGKILL tests"]
fn app_exit_harness_entry() {
    let mode = match std::env::var(HARNESS_ENV) {
        Ok(mode) => mode,
        Err(_) => return,
    };

    let temp_dir = std::env::temp_dir().join(format!(
        "libragent_3155_harness_{}_{}",
        std::process::id(),
        mode
    ));
    std::fs::create_dir_all(&temp_dir).expect("harness: create workspace");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("harness: tokio runtime");

    let mut shell = rt
        .block_on(PersistentShell::new(
            format!("3155-harness-{}-{}", std::process::id(), mode),
            temp_dir.clone(),
            ShellType::Bash,
        ))
        .expect("harness: PersistentShell::new");

    let shell_pid = shell.pid().expect("harness: shell pid");
    let (stdout, _, exit_code, _) = rt
        .block_on(shell.execute("sleep 600 & echo CHILD $!"))
        .expect("harness: start grandchild");
    assert_eq!(exit_code, 0, "harness: grandchild spawn failed: {stdout}");
    let grandchild_pid = parse_child_pid(&stdout);

    match mode.as_str() {
        HARNESS_MODE_TREE => {
            println!("SHELL_PID {shell_pid}");
            println!("CHILD_PID {grandchild_pid}");
            std::io::stdout().flush().expect("harness: flush pids");
            std::mem::forget(shell);
            std::thread::sleep(Duration::from_secs(60 * 60));
        }
        HARNESS_MODE_AFTER_SHELL_DROP => {
            drop(shell);
            println!("SHELL_PID {shell_pid}");
            println!("CHILD_PID {grandchild_pid}");
            std::io::stdout().flush().expect("harness: flush pids");
            std::thread::sleep(Duration::from_secs(60 * 60));
        }
        other => panic!("unknown harness mode: {other}"),
    }
}

fn run_sigkill_tree_test(mode: &str) {
    let exe = std::env::current_exe().expect("test binary path");
    let mut harness = Command::new(&exe)
        .arg("--exact")
        .arg(HARNESS_TEST)
        .arg("--ignored")
        .arg("--nocapture")
        .env(HARNESS_ENV, mode)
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

    let rc = unsafe { libc::kill(harness_pid as i32, libc::SIGKILL) };
    assert_eq!(rc, 0, "failed to SIGKILL harness {harness_pid}");
    let _ = harness.wait();

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !pid_alive(child_pid) {
            return;
        }
        if Instant::now() >= deadline {
            unsafe {
                libc::kill(-(shell_pid as i32), libc::SIGKILL);
            }
            panic!(
                "#3155 regression (mode={mode}): 15s after SIGKILL of app {harness_pid}, \
                 grandchild {child_pid} still alive"
            );
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

#[test]
fn unix_shell_tree_dies_with_app_sigkill() {
    run_sigkill_tree_test(HARNESS_MODE_TREE);
}

#[test]
fn unix_background_child_dies_after_shell_drop_then_app_sigkill() {
    run_sigkill_tree_test(HARNESS_MODE_AFTER_SHELL_DROP);
}

#[tokio::test]
async fn watcher_drop_with_live_group_does_not_kill_members() {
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
    drop(watch);

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "group still had members: Drop must keep watch armed, not SIGKILL the group"
    );

    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn persistent_shell_drop_keeps_watch_armed_for_background_child() {
    let temp_dir =
        std::env::temp_dir().join(format!("libragent_3155_armed_{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("temp dir");

    let mut shell = PersistentShell::new(
        format!("3155-armed-{}", std::process::id()),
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
    let child_pid = parse_child_pid(&stdout);

    shell.terminate().await.expect("terminate");
    drop(shell);

    std::thread::sleep(Duration::from_millis(400));
    assert!(
        pid_alive(child_pid),
        "after shell terminate/drop with a live group member, the child must still be alive \
         (watch stays armed; group was not signalled by Drop)"
    );

    unsafe {
        libc::kill(child_pid as i32, libc::SIGKILL);
    }
    let _ = std::fs::remove_dir_all(&temp_dir);
}
