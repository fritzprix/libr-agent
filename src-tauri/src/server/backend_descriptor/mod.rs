//! Per-runtime discovery records for running backends — not locks.
//!
//! The records themselves stay lock-free.
//!
//! Every backend process writes its own small JSON file next to its
//! database: `<db file>.backend.<pid>.json`, holding who it is (`pid`) and
//! where it listens (`port`). Another process on the same profile reads the
//! records to find those backends instead of being refused. Nothing here
//! stops a second app from starting (#2700) — and a second runtime never
//! hides the first one, because each runtime owns its own record.
//!
//! The records also guard startup recovery: a process that finds a live
//! backend must not rewrite that backend's `Busy` / `Queued` sessions.
//!
//! A record counts as live only when its `pid` is another running process,
//! its `port` accepts a loopback connection, and — when both sides carry a
//! process start marker — the live pid's marker equals the marker the writer
//! recorded, proving the pid still belongs to the backend that wrote it
//! (#3234). The port check covers a crashed backend whose pid the OS has
//! since given to an unrelated process. Records whose pid is definitively
//! dead, records whose live pid is proven to be a different process, and
//! pre-marker records that have outlived the startup grace window — crash
//! residue that can never prove its writer — are swept away.

mod record;
mod scan;
#[cfg(test)]
mod tests;

pub use record::{init, BackendDescriptor};

use record::{db_path, publish_at, read_descriptor, record_path_for, unpublish_at};
use scan::{
    find_live_backend_with_probes, loopback_port_accepts, other_backend_record_for, probe_pid,
    probe_start_marker,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Backend the chat screen should call.
///
/// [`find_live_backend_with_probes`] skips this process, so the frontend that
/// hosts the backend would otherwise wait forever for "another" record
/// (#2823, B-01). An attached frontend still prefers the other process's
/// record.
pub fn find_chat_backend() -> Option<BackendDescriptor> {
    let db_path = db_path()?;
    chat_backend_from(
        db_path,
        std::process::id(),
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    )
}

fn chat_backend_from(
    db_path: &Path,
    own_pid: u32,
    pid_probe: impl Fn(u32) -> Option<bool>,
    marker_probe: impl Fn(u32) -> Option<i64>,
    port_accepts: impl Fn(u16) -> bool,
    now_ms: i64,
) -> Option<BackendDescriptor> {
    if let Some(other) = find_live_backend_with_probes(
        db_path,
        own_pid,
        &pid_probe,
        &marker_probe,
        &port_accepts,
        now_ms,
    ) {
        return Some(other);
    }
    let descriptor = read_descriptor(&record_path_for(db_path, own_pid))?;
    if descriptor.pid == own_pid && descriptor.port != 0 && port_accepts(descriptor.port) {
        Some(descriptor)
    } else {
        None
    }
}

/// The record file of another live or booting backend on this profile, if
/// one exists.
///
/// Since #2855 this never blocks a second HTTP server — every GUI hosts
/// its own backend on its own port. Callers use it to pick a single owner
/// for one-per-profile resources (log rotation, the extension bridge port,
/// the TUI's host choice).
fn other_backend_record() -> Option<PathBuf> {
    let db_path = db_path()?;
    other_backend_record_for(
        db_path,
        std::process::id(),
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    )
}

/// True when some other runtime on this database is still up or booting.
pub fn profile_has_other_backend() -> bool {
    other_backend_record().is_some()
}

/// Publish this process as a backend for the database given to [`init`].
///
/// Each runtime has its own record file, so publishing never hides or
/// replaces another running backend's record.
pub fn publish(port: u16) -> std::io::Result<()> {
    let db_path =
        db_path().ok_or_else(|| std::io::Error::other("backend descriptor not initialized"))?;
    publish_at(db_path, port)
}

/// Remove this process's own backend record on clean shutdown.
pub fn unpublish() {
    if let Some(db_path) = db_path() {
        let _ = unpublish_at(db_path, std::process::id());
    }
}

/// True once this process has published its own record and its port
/// accepts a loopback connection.
fn own_record_is_live() -> bool {
    let Some(db_path) = db_path() else {
        return false;
    };
    let path = record_path_for(db_path, std::process::id());
    match read_descriptor(&path) {
        Some(descriptor) => descriptor.port != 0 && loopback_port_accepts(descriptor.port),
        None => false,
    }
}

/// Block until this process's own backend record is live, or `timeout`
/// elapses. The startup-race winner calls this before releasing the
/// startup lock, so the loser's re-check under the lock can find the
/// published record instead of starting a second backend (#2757).
pub fn wait_until_own_record_live(timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while !own_record_is_live() {
        if let Some(err) = super::take_http_bind_error() {
            return Err(err);
        }
        if Instant::now() >= deadline {
            return Err("HTTP server did not publish this process's backend record".to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}
