//! Platform-specific process liveness probes, start markers, and proven-dead checks.

use std::io;

/// Liveness via `kill(2)` with signal 0 — an existence check that delivers
/// no signal.
///
/// The syscall replaces spawning `/usr/bin/kill -0`, whose child inherited
/// our stderr: every probe of a dead pid leaked
/// `kill: (<pid>): No such process` onto the terminal at startup (#2882).
///
/// Matches the Windows probe's #2823 contract: `EPERM` means the pid exists
/// but we may not signal it (alive), `ESRCH` is positive proof of death, and
/// any other errno is `Err` — which `probe_proves_dead` never counts as dead.
#[cfg(unix)]
pub(crate) fn process_is_alive(pid: u32) -> io::Result<bool> {
    // `pid_t` is `c_int`; a pid above it cannot exist on this platform, so
    // it is positively gone. (Without this guard a huge `u32` pid wraps to a
    // negative `pid_t` and `kill(2)` would address a process *group*.)
    let Ok(pid_t) = i32::try_from(pid) else {
        return Ok(false);
    };
    // Safety: kill(2) with signal 0 only checks existence and permission.
    if unsafe { libc::kill(pid_t, 0) } == 0 {
        return Ok(true);
    }
    let err = io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::ESRCH) => Ok(false),
        Some(libc::EPERM) => Ok(true),
        _ => Err(err),
    }
}

#[cfg(windows)]
pub(crate) fn process_is_alive(pid: u32) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // A failed open is not proof the pid is dead. Treating it as dead makes
        // the next frontend delete a live backend's record and start a second
        // server (#2823). 87 = no such process. 5 = it exists, but this process
        // may not query it.
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(87) => Ok(false),
            Some(5) => Ok(true),
            _ => Err(err),
        };
    }

    let mut exit_code = 0;
    let is_alive = unsafe { GetExitCodeProcess(handle, &mut exit_code) != 0 && exit_code == 259 };
    unsafe {
        CloseHandle(handle);
    }
    Ok(is_alive)
}

/// The OS start marker of `pid` in a platform's own unit — Linux clock
/// ticks since boot, Windows 100-ns FILETIME intervals, macOS microseconds
/// since the epoch — or `None` when it cannot be read. The units are
/// **not** milliseconds; only equality
/// between two readings of the same pid is meaningful: equal readings
/// identify the same process lifetime, different ones mean pid reuse.
///
/// Session ownership (#2856) uses this to drop an ownership row whose pid
/// the OS has already handed to a new process, without waiting for the
/// owner's heartbeat to lapse.
#[cfg(target_os = "linux")]
pub(crate) fn process_start_marker(pid: u32) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Field 2 (comm) may contain spaces and parentheses, so parse only
    // after the last ')'. Field 22 (starttime) is then the 20th token.
    let after_comm = stat.rfind(')').map(|idx| &stat[idx + 1..])?;
    let starttime_ticks: i64 = after_comm.split_whitespace().nth(19)?.parse().ok()?;
    // Clock ticks since boot: comparable between processes of one boot,
    // which is exactly the pid-reuse window this guards.
    Some(starttime_ticks)
}

/// See the [`process_start_marker`] contract above.
#[cfg(windows)]
pub(crate) fn process_start_marker(pid: u32) -> Option<i64> {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return None;
    }
    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit_time = creation;
    let mut kernel_time = creation;
    let mut user_time = creation;
    let ok = unsafe {
        GetProcessTimes(
            handle,
            &mut creation,
            &mut exit_time,
            &mut kernel_time,
            &mut user_time,
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return None;
    }
    Some(((creation.dwHighDateTime as i64) << 32) | (creation.dwLowDateTime as i64))
}

/// See the [`process_start_marker`] contract above.
#[cfg(target_os = "macos")]
pub(crate) fn process_start_marker(pid: u32) -> Option<i64> {
    // `proc_pidinfo(PROC_PIDTBSDINFO)` fills the libc-defined
    // `proc_bsdinfo`, whose `pbi_start_tv*` pair is the process start
    // time in seconds and microseconds since the epoch (#3234).
    let Ok(pid_t) = i32::try_from(pid) else {
        return None;
    };
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // Safety: the buffer is exactly `size` bytes of writable memory.
    let written = unsafe {
        libc::proc_pidinfo(
            pid_t,
            libc::PROC_PIDTBSDINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if written != size {
        return None;
    }
    Some(info.pbi_start_tvsec as i64 * 1_000_000 + info.pbi_start_tvusec as i64)
}

/// See the [`process_start_marker`] contract above: no probe available.
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn process_start_marker(_pid: u32) -> Option<i64> {
    // No probe exists for this platform. Ownership then relies on the
    // heartbeat timeout instead, which is the universal path.
    None
}

/// True only when a liveness probe positively proves the process gone.
///
/// `Ok(true)` (alive) and `Err` (the probe itself failed, or the pid cannot
/// be proven either way) both keep the entry: a destructive sweep must
/// require *proof* of death, never infer it from a broken probe (#2823
/// contract, #2858 G2.2).
pub(crate) fn probe_proves_dead(probe: io::Result<bool>) -> bool {
    matches!(probe, Ok(false))
}

/// True when `pid` is proven dead by the platform probe. An unprovable pid
/// is not dead: sweeps that delete per-process state must use this, not
/// `process_is_alive(..).ok() == Some(true)` (#2858 G2.2).
pub(crate) fn pid_is_proven_dead(pid: u32) -> bool {
    probe_proves_dead(process_is_alive(pid))
}

#[cfg(test)]
mod proven_dead_tests {
    use super::*;
    use std::io;

    #[test]
    fn alive_and_unprovable_pids_are_not_dead() {
        assert!(
            !probe_proves_dead(Ok(true)),
            "a live process must never count as dead"
        );
        assert!(
            !probe_proves_dead(Err(io::Error::other("probe broken"))),
            "an unprovable pid must never count as dead"
        );
    }

    #[test]
    fn only_a_positive_death_proof_counts_as_dead() {
        assert!(probe_proves_dead(Ok(false)));
    }

    /// Backend-record identity on macOS (#3234) depends on the probe
    /// reading a real marker; a `None` stub would leave macOS on the
    /// pre-fix live-record rule.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_reads_a_start_marker_for_a_live_process() {
        let own = std::process::id();
        let marker = process_start_marker(own);
        assert!(
            marker.is_some(),
            "the macOS probe must read our own start marker"
        );
        assert_eq!(marker, process_start_marker(own), "readings must be stable");
    }
}
