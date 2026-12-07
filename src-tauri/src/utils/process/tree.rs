//! Unix process-group inspection and PPID descendant discovery.

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Command;

pub(super) fn process_group_id(pid: u32) -> Option<u32> {
    let output = Command::new("ps")
        .args(["-o", "pgid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// True when at least one live process belongs to process group `pgid`.
///
/// Used when the group leader is already dead: surviving members still carry
/// `PGID == leader pid` (issue #2652), so the group id stays a safe,
/// ownership-scoped signal target even though the leader is gone.
pub(super) fn unix_process_group_has_members(pgid: u32) -> bool {
    let Ok(output) = Command::new("ps").args(["-A", "-o", "pgid="]).output() else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .filter_map(|value| value.parse::<u32>().ok())
        .any(|value| value == pgid)
}

/// Collect child processes keyed by parent process ID.
///
/// On Linux, this inspects `/proc/*/status` for zero-process-spawn performance.
#[cfg(target_os = "linux")]
fn build_children_by_ppid() -> HashMap<u32, Vec<u32>> {
    use std::fs;

    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return children_by_ppid;
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid <= 1 {
            continue;
        }
        let status_path = entry.path().join("status");
        let Ok(status) = fs::read_to_string(status_path) else {
            continue;
        };
        let Some(ppid_line) = status.lines().find(|line| line.starts_with("PPid:")) else {
            continue;
        };
        let Some(ppid) = ppid_line
            .split_whitespace()
            .nth(1)
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        children_by_ppid.entry(ppid).or_default().push(pid);
    }
    children_by_ppid
}

/// Parse the output of `ps -A -o pid=,ppid=` into a map of parent PID to child PIDs.
///
/// Ignores blank lines, lines with non-numeric entries, and processes with PID <= 1 (launchd / init).
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub(super) fn parse_ps_pid_ppid(stdout: &str) -> HashMap<u32, Vec<u32>> {
    let mut children_by_ppid: HashMap<u32, Vec<u32>> = HashMap::new();
    for line in stdout.lines() {
        let mut parts = line.split_whitespace();
        let (Some(pid_str), Some(ppid_str)) = (parts.next(), parts.next()) else {
            continue;
        };
        if let (Ok(pid), Ok(ppid)) = (pid_str.parse::<u32>(), ppid_str.parse::<u32>()) {
            if pid > 1 {
                children_by_ppid.entry(ppid).or_default().push(pid);
            }
        }
    }
    children_by_ppid
}

/// Collect child processes keyed by parent process ID.
///
/// On macOS and other non-Linux Unix platforms lacking `/proc`, this queries `ps -A -o pid=,ppid=`.
#[cfg(all(unix, not(target_os = "linux")))]
fn build_children_by_ppid() -> HashMap<u32, Vec<u32>> {
    let Ok(output) = Command::new("ps").args(["-A", "-o", "pid=,ppid="]).output() else {
        return HashMap::new();
    };
    if !output.status.success() {
        return HashMap::new();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_ps_pid_ppid(&stdout)
}

/// Collect every descendant of `root` by walking parent-child process relationships.
///
/// Chromium sandbox helpers often call `setpgid`/`setsid`, so killing only the
/// sidecar process group leaves orphaned browser processes that keep holding
/// the automation session open. PPID ancestry still reaches those children.
pub(super) fn collect_descendant_pids(root: u32) -> Vec<u32> {
    let children_by_ppid = build_children_by_ppid();
    let mut ordered = Vec::new();
    let mut seen = HashSet::from([root]);
    let mut queue = VecDeque::from([root]);
    while let Some(current) = queue.pop_front() {
        let Some(children) = children_by_ppid.get(&current) else {
            continue;
        };
        for &child in children {
            if seen.insert(child) {
                ordered.push(child);
                queue.push_back(child);
            }
        }
    }
    ordered
}
