//! Unified record directory scanner, probes, and liveness/sweep rules.

use super::record::{
    parse_record_pid, read_descriptor, record_prefix, BackendDescriptor, PORT_PROBE_TIMEOUT,
    STARTUP_GRACE_MS,
};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};

pub(super) fn loopback_port_accepts(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, PORT_PROBE_TIMEOUT).is_ok()
}

/// A pid probe: `Some(true)` alive, `Some(false)` definitively gone, `None`
/// the probe itself failed. A failed probe never sweeps and never matches —
/// recovery must not be blocked forever by a record nobody can verify, and
/// must not delete a record it cannot prove dead.
pub(super) fn probe_pid(pid: u32) -> Option<bool> {
    crate::utils::process::process_is_alive(pid).ok()
}

pub(super) fn probe_start_marker(pid: u32) -> Option<i64> {
    crate::utils::process::process_start_marker(pid)
}

/// Whether the live pid behind a record is proven to be the very process
/// that wrote it (#3234). A live pid plus an accepting port is not enough:
/// after a crash the OS can hand the pid to an unrelated process (on Linux
/// even a thread id of another process can pass `kill(pid, 0)`), and the
/// current process may already accept the recorded port itself.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RecordIdentity {
    /// The live pid's start marker equals the one the writer recorded:
    /// the same process lifetime, so the record is from its writer.
    Proven,
    /// The live pid's start marker differs: the pid was reused by a
    /// different process. Positive proof — the record must be swept.
    ProvenDifferent,
    /// No marker on the record (written by an old build) or no marker probe
    /// on this platform (macOS): identity can neither be proven nor
    /// disproven, so the legacy live rule applies unchanged.
    Unknown,
}

pub(super) fn record_identity(
    record_marker: Option<i64>,
    live_marker: Option<i64>,
) -> RecordIdentity {
    match (record_marker, live_marker) {
        (Some(recorded), Some(current)) if recorded == current => RecordIdentity::Proven,
        (Some(_), Some(_)) => RecordIdentity::ProvenDifferent,
        _ => RecordIdentity::Unknown,
    }
}

/// Classification of one `<db>.backend.<pid>.json` record visited by
/// [`scan_records`].
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ScannedRecord {
    /// Another live process whose port accepts loopback connections.
    Live {
        path: PathBuf,
        descriptor: BackendDescriptor,
    },
    /// Another live process whose port is not answering yet, still within
    /// [`STARTUP_GRACE_MS`].
    Booting {
        path: PathBuf,
        descriptor: BackendDescriptor,
    },
    /// Another live process whose port is not answering and past
    /// [`STARTUP_GRACE_MS`]; left on disk.
    Stale,
    /// Definitively dead pid, reused pid (`ProvenDifferent`), or pre-marker
    /// record past [`STARTUP_GRACE_MS`]; removed from disk.
    Swept,
    /// Unreadable JSON, mismatched pid, or port 0; left on disk.
    Broken,
    /// Pid probe failed (`None`); never swept and never matched.
    Unprovable,
    /// This process's own record; never swept here.
    Own,
}

fn classify_record(
    path: PathBuf,
    pid: u32,
    own_pid: u32,
    pid_probe: &impl Fn(u32) -> Option<bool>,
    marker_probe: &impl Fn(u32) -> Option<i64>,
    port_accepts: &impl Fn(u16) -> bool,
    now_ms: i64,
) -> ScannedRecord {
    // Our own record is not "another backend", and is never swept here.
    if pid == own_pid {
        return ScannedRecord::Own;
    }
    match pid_probe(pid) {
        Some(false) => {
            // Crash residue from a process the OS has fully released.
            let _ = std::fs::remove_file(&path);
            return ScannedRecord::Swept;
        }
        Some(true) => {}
        None => return ScannedRecord::Unprovable,
    }
    let Some(descriptor) = read_descriptor(&path) else {
        return ScannedRecord::Broken;
    };
    // A record whose content disagrees with its file name is broken.
    if descriptor.pid != pid || descriptor.port == 0 {
        return ScannedRecord::Broken;
    }
    // A live pid is not the backend: if the start marker proves the pid
    // now belongs to a different process, the record is crash residue
    // under pid reuse and gets swept, not trusted (#3234). Checked
    // before the port probe so reused-pid records whose port is shut
    // get swept too, not just the ones whose port answers.
    if record_identity(descriptor.start_marker, marker_probe(pid))
        == RecordIdentity::ProvenDifferent
    {
        let _ = std::fs::remove_file(&path);
        return ScannedRecord::Swept;
    }
    // Upgrade residue (#3234): a record written before start markers
    // existed can never prove its writer. Past the startup grace
    // window it is crash residue — a live backend publishes a marked
    // record of its own at boot — so it is swept instead of blocking
    // recovery forever. Within the window the legacy live rule still
    // applies, covering a pre-marker build that is still booting.
    if descriptor.start_marker.is_none()
        && now_ms.saturating_sub(descriptor.started_at_ms) >= STARTUP_GRACE_MS
    {
        let _ = std::fs::remove_file(&path);
        return ScannedRecord::Swept;
    }
    if port_accepts(descriptor.port) {
        ScannedRecord::Live { path, descriptor }
    } else if now_ms.saturating_sub(descriptor.started_at_ms) < STARTUP_GRACE_MS {
        ScannedRecord::Booting { path, descriptor }
    } else {
        ScannedRecord::Stale
    }
}

/// Walk record files for `db_path`, classifying each and applying the
/// unified liveness and sweep rules (#2823, #3234).
///
/// Lazy iterator: consumers that only need the first matching record stop
/// without probing remaining ports.
pub(super) fn scan_records<'a, Fp, Fm, Fport>(
    db_path: &Path,
    own_pid: u32,
    pid_probe: Fp,
    marker_probe: Fm,
    port_accepts: Fport,
    now_ms: i64,
) -> impl Iterator<Item = ScannedRecord> + 'a
where
    Fp: Fn(u32) -> Option<bool> + 'a,
    Fm: Fn(u32) -> Option<i64> + 'a,
    Fport: Fn(u16) -> bool + 'a,
{
    let prefix = record_prefix(db_path);
    let entries = db_path.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    entries
        .into_iter()
        .flat_map(|rd| rd.flatten())
        .filter_map(move |entry| {
            let name = entry.file_name();
            let pid = parse_record_pid(name.to_str()?, &prefix)?;
            Some(classify_record(
                entry.path(),
                pid,
                own_pid,
                &pid_probe,
                &marker_probe,
                &port_accepts,
                now_ms,
            ))
        })
}

/// Scan for live records of other runtimes on this database and return the
/// most recently started one.
pub(super) fn find_live_backend_with_probes(
    db_path: &Path,
    own_pid: u32,
    pid_probe: impl Fn(u32) -> Option<bool>,
    marker_probe: impl Fn(u32) -> Option<i64>,
    port_accepts: impl Fn(u16) -> bool,
    now_ms: i64,
) -> Option<BackendDescriptor> {
    let mut newest: Option<BackendDescriptor> = None;
    for record in scan_records(
        db_path,
        own_pid,
        pid_probe,
        marker_probe,
        port_accepts,
        now_ms,
    ) {
        if let ScannedRecord::Live { descriptor, .. } = record {
            let newer = newest
                .as_ref()
                .is_none_or(|current| descriptor.started_at_ms >= current.started_at_ms);
            if newer {
                newest = Some(descriptor);
            }
        }
    }
    newest
}

/// Return the record path of the first other live or booting backend on
/// `db_path`, if any.
pub(super) fn other_backend_record_for(
    db_path: &Path,
    own_pid: u32,
    pid_probe: impl Fn(u32) -> Option<bool>,
    marker_probe: impl Fn(u32) -> Option<i64>,
    port_accepts: impl Fn(u16) -> bool,
    now_ms: i64,
) -> Option<PathBuf> {
    scan_records(
        db_path,
        own_pid,
        pid_probe,
        marker_probe,
        port_accepts,
        now_ms,
    )
    .find_map(|record| match record {
        ScannedRecord::Live { path, .. } | ScannedRecord::Booting { path, .. } => Some(path),
        _ => None,
    })
}
