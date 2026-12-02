//! Liveness and pid-reuse checks for stored session ownership rows.

use std::io;

use super::identity::stale_before_ms;

/// Stored ownership of one session.
#[derive(Debug)]
pub(super) struct OwnerRow {
    pub owner_run: String,
    pub owner_pid: i64,
    pub owner_started_marker: i64,
    pub heartbeat_at: i64,
}

/// True when `pid` is definitively gone: it no longer exists, or it now
/// belongs to a process with a different OS start marker (pid reuse). An
/// unprovable pid is not proof of death (#2823 contract): only a positive
/// `Ok(false)` from the liveness probe kills the row, so a broken probe can
/// never destroy a live backend's lock (#2858 G2.2 rule).
pub(super) fn owner_is_dead_with_marker(
    pid: u32,
    recorded_marker: i64,
    is_alive: fn(u32) -> io::Result<bool>,
) -> bool {
    match is_alive(pid) {
        Ok(false) => true,
        Ok(true) => match (
            recorded_marker,
            crate::utils::process::process_start_marker(pid),
        ) {
            (recorded, Some(current)) if recorded != 0 => recorded != current,
            _ => false,
        },
        Err(_) => false,
    }
}

pub(super) fn owner_is_dead_with(row: &OwnerRow, is_alive: fn(u32) -> io::Result<bool>) -> bool {
    let Ok(pid) = u32::try_from(row.owner_pid) else {
        return true; // a pid that cannot name a process is a broken row
    };
    owner_is_dead_with_marker(pid, row.owner_started_marker, is_alive)
}

pub(super) fn row_is_live(row: &OwnerRow) -> bool {
    row.heartbeat_at > stale_before_ms()
        && !owner_is_dead_with(row, crate::utils::process::process_is_alive)
}
