use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use super::kill::signal_kill;
use super::tree::{collect_descendant_pids, parse_ps_pid_ppid, unix_process_group_has_members};
use super::*;

/// Issue #3155: the app-exit watcher must never arm for a pid whose
/// process group could be the machine's — pid 0 means "my group" to
/// `kill(2)` and pid 1 is init.
#[test]
fn app_exit_watcher_refuses_protected_pids() {
    assert!(watch_process_tree_on_app_exit(0).is_err());
    assert!(watch_process_tree_on_app_exit(1).is_err());
}

/// After Drop's reaper `wait`s the watcher, `kill(0)` fails (no zombie).
fn wait_until_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if !process_is_alive(pid).unwrap_or(false) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// While the group still has members, Drop must not SIGKILL them; the
/// watcher stays alive until the group empties. The reaper holds `Child`
/// so a live watcher is not a zombie (`kill(0)` is meaningful here).
#[test]
fn app_exit_watcher_keeps_armed_while_group_has_members() {
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new("/bin/bash");
    cmd.args(["-c", "sleep 600 & echo CHILD $!; wait"]);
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
    let mut leader = cmd.spawn().expect("spawn setsid bash");
    let leader_pid = leader.id();
    let stdout = leader.stdout.take().expect("stdout");
    let child_pid: u32 = BufReader::new(stdout)
        .lines()
        .find_map(|line| {
            line.ok()
                .and_then(|l| l.strip_prefix("CHILD ").map(|s| s.trim().to_string()))
                .and_then(|s| s.parse().ok())
        })
        .expect("CHILD pid");

    let watch = watch_process_tree_on_app_exit(leader_pid).expect("arm");
    let watcher_pid = watch.watcher_pid();
    let _ = leader.kill();
    let _ = leader.wait();
    assert!(
        unix_process_group_has_members(leader_pid),
        "background child must keep the group non-empty"
    );

    drop(watch);
    thread::sleep(Duration::from_millis(400));
    assert!(
        process_is_alive(child_pid).unwrap_or(false),
        "armed watch must not SIGKILL remaining group members"
    );
    assert!(
        process_is_alive(watcher_pid).unwrap_or(false),
        "watcher must still be polling while the group has members"
    );

    let _ = signal_kill(child_pid as i32);
    assert!(
        wait_until_dead(watcher_pid, Duration::from_secs(5)),
        "watcher must self-disarm after the last group member exits"
    );
}

/// When the group is empty, the watcher exits and the reaper reaps it.
/// Assert the pid is gone — a forget/leak path leaves a zombie that
/// still passes `kill(0)`.
#[test]
fn app_exit_watcher_disarms_when_group_empty() {
    use std::os::unix::process::CommandExt;

    let mut cmd = Command::new("sleep");
    cmd.arg("30");
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().expect("spawn setsid sleep");
    let pid = child.id();
    let watch = watch_process_tree_on_app_exit(pid).expect("arm");
    let watcher_pid = watch.watcher_pid();

    let _ = child.kill();
    let _ = child.wait().expect("reap shell");
    assert!(
        !unix_process_group_has_members(pid),
        "reaped leader with no children => empty group"
    );

    drop(watch);
    assert!(
        wait_until_dead(watcher_pid, Duration::from_secs(5)),
        "watcher must exit once the group is empty (leak would keep it alive)"
    );
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn collect_descendant_pids_finds_child_process() {
    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep");
    let child_pid = child.id();
    let parent_pid = std::process::id();

    // /proc status can lag a moment after spawn.
    let mut found = Vec::new();
    for _ in 0..20 {
        found = collect_descendant_pids(parent_pid);
        if found.contains(&child_pid) {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    let _ = child.kill();
    let _ = child.wait();

    assert!(
        found.contains(&child_pid),
        "expected child {child_pid} among descendants of {parent_pid}, got {found:?}"
    );
}

#[test]
fn force_kill_process_tree_reaps_child() {
    let mut child = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep");
    let child_pid = child.id();

    force_kill_process_tree(child_pid).expect("kill tree");
    // Parent must wait() to reap the zombie; kill -0 still succeeds on zombies.
    let status = child.wait().expect("reap killed child");
    assert!(
        !status.success(),
        "child {child_pid} should have been killed, got {status}"
    );
    assert!(
        !process_is_alive(child_pid).unwrap_or(true),
        "child {child_pid} should be gone after wait()"
    );
}

/// Issue #2652: when the wrapper (group leader) dies before the tree kill
/// arrives — the race the reported build hit — the long-lived child stays
/// alive holding the dead leader's PGID. The sweep must still reach it.
#[cfg(unix)]
#[test]
fn force_kill_process_tree_sweeps_group_when_root_already_dead() {
    use std::os::unix::process::CommandExt;

    let pid_file = std::env::temp_dir().join(format!(
        "issue2652-sweep-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));

    let mut command = Command::new("bash");
    command.args([
        "-c",
        &format!("sleep 60 & echo $! > '{}'; wait", pid_file.display()),
    ]);
    command.process_group(0); // group leader, like the isolation manager
    command.stdin(Stdio::null());
    command.stdout(Stdio::null());
    command.stderr(Stdio::null());
    let mut wrapper = command.spawn().expect("spawn bash wrapper");
    let wrapper_pid = wrapper.id();

    let child_pid = {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            if let Some(pid) = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|content| content.trim().parse::<u32>().ok())
            {
                break pid;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "child sleep never reported its pid"
            );
            thread::sleep(Duration::from_millis(50));
        }
    };
    let _ = std::fs::remove_file(&pid_file);

    // Simulate the race: the wrapper dies first, leaving the child alive
    // with PGID == wrapper pid and reparented away from the tree walk.
    force_kill_process(wrapper_pid).expect("kill wrapper");
    wrapper.wait().expect("reap wrapper"); // zombies still answer kill -0

    force_kill_process_tree(wrapper_pid).expect("sweep dead leader's group");

    // The child is reparented to init, so once dead it is reaped there and
    // kill -0 starts failing.
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    while process_is_alive(child_pid).unwrap_or(false) && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
    assert!(
        !process_is_alive(child_pid).unwrap_or(true),
        "child {child_pid} must be swept with its dead leader's group"
    );
}

#[test]
fn parse_ps_pid_ppid_handles_spaces_blanks_and_excludes_init() {
    let sample = "
       1       0
       2       0
     100       1
     200     100
     201     100
     invalid line
     999
    ";
    let map = parse_ps_pid_ppid(sample);
    // PID 1 should be excluded
    assert!(!map.values().any(|children| children.contains(&1)));
    // PID 2 has ppid 0
    assert_eq!(map.get(&0), Some(&vec![2]));
    // PID 100 has ppid 1
    assert_eq!(map.get(&1), Some(&vec![100]));
    // PID 200, 201 have ppid 100
    assert_eq!(map.get(&100), Some(&vec![200, 201]));
    // Invalid lines ignored
    assert_eq!(map.get(&999), None);
}

/// Issue #2882: the Unix liveness probe must write nothing to our
/// stderr. The old implementation spawned `/usr/bin/kill -0 <dead pid>`,
/// whose child inherited our stderr and printed
/// `kill: (<pid>): No such process` on every startup.
///
/// The probe's own stderr can only be observed from outside, so this
/// test re-executes the test binary once in "helper" mode (probe a pid
/// the OS has already reaped, then exit) and asserts the helper child's
/// captured stderr is empty.
#[test]
fn probe_of_dead_pid_writes_nothing_to_stderr() {
    const HELPER_ENV: &str = "LIBRAGENT_PROBE_STDERR_HELPER";
    if std::env::var_os(HELPER_ENV).is_some() {
        // Helper mode: probe a pid the OS has reaped, then report
        // success. The parent asserts on our captured stderr.
        let mut child = Command::new("sleep")
            .arg("0")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn sleep");
        let dead_pid = child.id();
        child.wait().expect("reap sleep");
        let dead = process_is_alive(dead_pid).expect("probe a reaped pid");
        assert!(!dead, "reaped pid {dead_pid} must be proven dead");
        return;
    }

    let exe = std::env::current_exe().expect("test binary path");
    let output = Command::new(exe)
        .args([
            "--exact",
            "utils::process::tests::probe_of_dead_pid_writes_nothing_to_stderr",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(HELPER_ENV, "1")
        .output()
        .expect("re-execute test binary as probe helper");
    assert!(
        output.status.success(),
        "helper probe run failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).trim(),
        "",
        "probing a dead pid must write nothing to stderr (#2882)"
    );
}
