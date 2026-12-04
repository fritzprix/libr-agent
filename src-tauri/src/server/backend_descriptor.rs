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

use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Middle of every record name, between the database file name and the pid.
const RECORD_INFIX: &str = ".backend.";

/// Final extension of every record file.
const RECORD_SUFFIX: &str = ".json";

/// How long the loopback port probe may take.
const PORT_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// How long a freshly published record may still count as a live backend
/// even before its port answers: the window in which the hosting process
/// is still binding its HTTP server. Past it, a record whose port does not
/// answer is stale (crash residue, pid reuse) and must not count forever
/// (#2823).
const STARTUP_GRACE_MS: i64 = 30_000;

static DB_PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendDescriptor {
    /// Process that hosts the backend.
    pub pid: u32,
    /// Loopback port of its Session API.
    pub port: u16,
    /// When that process published the record (Unix milliseconds).
    pub started_at_ms: i64,
    /// OS start marker of the writing process at publish time (#3234).
    /// `None` for records written by builds without marker support and on
    /// platforms without a marker probe; then identity stays unprovable.
    /// Only equality between two marker readings of the same pid is
    /// meaningful — never compare it with [`Self::started_at_ms`].
    #[serde(default)]
    pub start_marker: Option<i64>,
}

/// Where the record of one pid's runtime on the given database lives.
///
/// Keyed by the database, not the data dir: the `prod` and `dev` profiles
/// share a data dir but are separate backends with separate databases.
fn record_path_for(db_path: &Path, pid: u32) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!("{RECORD_INFIX}{pid}{RECORD_SUFFIX}"));
    db_path.with_file_name(name)
}

/// Set once at startup, before the HTTP server and recovery start.
pub fn init(db_path: &Path) {
    let _ = DB_PATH.set(db_path.to_path_buf());
}

fn read_descriptor(path: &Path) -> Option<BackendDescriptor> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn loopback_port_accepts(port: u16) -> bool {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    TcpStream::connect_timeout(&addr, PORT_PROBE_TIMEOUT).is_ok()
}

/// A pid probe: `Some(true)` alive, `Some(false)` definitively gone, `None`
/// the probe itself failed. A failed probe never sweeps and never matches —
/// recovery must not be blocked forever by a record nobody can verify, and
/// must not delete a record it cannot prove dead.
fn probe_pid(pid: u32) -> Option<bool> {
    crate::utils::process::process_is_alive(pid).ok()
}

fn probe_start_marker(pid: u32) -> Option<i64> {
    crate::utils::process::process_start_marker(pid)
}

/// Whether the live pid behind a record is proven to be the very process
/// that wrote it (#3234). A live pid plus an accepting port is not enough:
/// after a crash the OS can hand the pid to an unrelated process (on Linux
/// even a thread id of another process can pass `kill(pid, 0)`), and the
/// current process may already accept the recorded port itself.
#[derive(Debug, PartialEq, Eq)]
enum RecordIdentity {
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

fn record_identity(record_marker: Option<i64>, live_marker: Option<i64>) -> RecordIdentity {
    match (record_marker, live_marker) {
        (Some(recorded), Some(current)) if recorded == current => RecordIdentity::Proven,
        (Some(_), Some(_)) => RecordIdentity::ProvenDifferent,
        _ => RecordIdentity::Unknown,
    }
}

/// Scan for live records of other runtimes on this database and return the
/// most recently started one. Records of definitively-dead pids are swept,
/// and so are records whose live pid is proven not to be the process that
/// wrote them, and pre-marker records past the startup grace window
/// (#3234). `now_ms` is wall-clock milliseconds, for the grace check.
fn find_live_backend_with_probes(
    db_path: &Path,
    own_pid: u32,
    pid_probe: impl Fn(u32) -> Option<bool>,
    marker_probe: impl Fn(u32) -> Option<i64>,
    port_accepts: impl Fn(u16) -> bool,
    now_ms: i64,
) -> Option<BackendDescriptor> {
    let prefix = format!(
        "{}{RECORD_INFIX}",
        db_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    );
    let dir = db_path.parent()?;
    let entries = std::fs::read_dir(dir).ok()?;
    let mut newest: Option<BackendDescriptor> = None;
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(pid_part) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(RECORD_SUFFIX))
        else {
            continue;
        };
        let Ok(pid) = pid_part.parse::<u32>() else {
            continue;
        };
        // Our own record is not "another backend", and is never swept here.
        if pid == own_pid {
            continue;
        }
        match pid_probe(pid) {
            Some(false) => {
                // Crash residue from a process the OS has fully released.
                let _ = std::fs::remove_file(entry.path());
                continue;
            }
            Some(true) => {}
            None => continue,
        }
        let Some(descriptor) = read_descriptor(&entry.path()) else {
            continue;
        };
        // A record whose content disagrees with its file name is broken.
        if descriptor.pid != pid || descriptor.port == 0 {
            continue;
        }
        // A live pid is not the backend: if the start marker proves the pid
        // now belongs to a different process, the record is crash residue
        // under pid reuse and gets swept, not trusted (#3234). Checked
        // before the port probe so reused-pid records whose port is shut
        // get swept too, not just the ones whose port answers.
        if record_identity(descriptor.start_marker, marker_probe(pid))
            == RecordIdentity::ProvenDifferent
        {
            let _ = std::fs::remove_file(entry.path());
            continue;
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
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        if !port_accepts(descriptor.port) {
            continue;
        }
        let newer = newest
            .as_ref()
            .is_none_or(|current| descriptor.started_at_ms >= current.started_at_ms);
        if newer {
            newest = Some(descriptor);
        }
    }
    newest
}

/// The backend another live process is hosting for the database given to
/// [`init`], if any. When several are up, the most recently started one.
///
/// `None` before [`init`], when there is no record, or when every record is
/// stale. A frontend that gets `Some` should use that backend's Session API
/// at `127.0.0.1:<port>`.
pub fn find_live_backend() -> Option<BackendDescriptor> {
    let db_path = DB_PATH.get()?;
    find_live_backend_with_probes(
        db_path,
        std::process::id(),
        probe_pid,
        probe_start_marker,
        loopback_port_accepts,
        chrono::Utc::now().timestamp_millis(),
    )
}

/// Backend the chat screen should call.
///
/// [`find_live_backend`] skips this process, so the frontend that hosts the
/// backend would otherwise wait forever for "another" record (#2823, B-01).
/// An attached frontend still prefers the other process's record.
pub fn find_chat_backend() -> Option<BackendDescriptor> {
    let db_path = DB_PATH.get()?;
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
///
/// Only a record whose pid is alive counts, and only while its port
/// accepts or it was published within [`STARTUP_GRACE_MS`]: a crashed
/// backend's record whose pid the OS later reuses must not count forever
/// (#2823). An unprovable pid counts as nothing — per [`probe_pid`]'s
/// contract, nothing may be gated on a record nobody can verify. A record
/// whose live pid is proven not to be the process that wrote it (start
/// marker differs) is not another backend and is swept; a pre-marker
/// record past the startup grace window is upgrade residue and is swept
/// too (#3234).
pub fn other_backend_record() -> Option<PathBuf> {
    let db_path = DB_PATH.get()?;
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

fn other_backend_record_for(
    db_path: &Path,
    own_pid: u32,
    pid_probe: impl Fn(u32) -> Option<bool>,
    marker_probe: impl Fn(u32) -> Option<i64>,
    port_accepts: impl Fn(u16) -> bool,
    now_ms: i64,
) -> Option<PathBuf> {
    let prefix = format!(
        "{}{RECORD_INFIX}",
        db_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    );
    let dir = db_path.parent()?;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(pid_part) = name
            .strip_prefix(&prefix)
            .and_then(|rest| rest.strip_suffix(RECORD_SUFFIX))
        else {
            continue;
        };
        let Ok(pid) = pid_part.parse::<u32>() else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        // Dead or unprovable pids do not block (#2823, G1.1).
        if pid_probe(pid) != Some(true) {
            continue;
        }
        let Some(descriptor) = read_descriptor(&entry.path()) else {
            continue;
        };
        if descriptor.pid != pid || descriptor.port == 0 {
            continue;
        }
        // A live pid whose start marker differs is not the process that
        // wrote this record — pid reuse. Sweep it so it can never block
        // startup recovery again (#3234).
        if record_identity(descriptor.start_marker, marker_probe(pid))
            == RecordIdentity::ProvenDifferent
        {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        // Upgrade residue (#3234), same rule as [`find_live_backend_with_probes`]:
        // a marker-less record past the grace window can never be a live
        // post-marker backend, so it is swept rather than left to block
        // recovery whenever its pid is reused and a port answers.
        if descriptor.start_marker.is_none()
            && now_ms.saturating_sub(descriptor.started_at_ms) >= STARTUP_GRACE_MS
        {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        let booting = now_ms.saturating_sub(descriptor.started_at_ms) < STARTUP_GRACE_MS;
        if port_accepts(descriptor.port) || booting {
            return Some(entry.path());
        }
    }
    None
}

fn publish_at(db_path: &Path, port: u16) -> std::io::Result<()> {
    let descriptor = BackendDescriptor {
        pid: std::process::id(),
        port,
        started_at_ms: chrono::Utc::now().timestamp_millis(),
        start_marker: probe_start_marker(std::process::id()),
    };
    let path = record_path_for(db_path, descriptor.pid);
    let body = serde_json::to_string(&descriptor).map_err(std::io::Error::other)?;
    // Write then rename, so a reader never sees a half-written record. The
    // temp name does not end in the record suffix, so scanners skip it.
    let mut tmp_name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    tmp_name.push(".tmp");
    let tmp = path.with_file_name(tmp_name);
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Publish this process as a backend for the database given to [`init`].
///
/// Each runtime has its own record file, so publishing never hides or
/// replaces another running backend's record.
pub fn publish(port: u16) -> std::io::Result<()> {
    let db_path = DB_PATH
        .get()
        .ok_or_else(|| std::io::Error::other("backend descriptor not initialized"))?;
    publish_at(db_path, port)
}

fn unpublish_at(db_path: &Path, pid: u32) -> std::io::Result<()> {
    let path = record_path_for(db_path, pid);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

/// Remove this process's own backend record on clean shutdown.
pub fn unpublish() {
    if let Some(db_path) = DB_PATH.get() {
        let _ = unpublish_at(db_path, std::process::id());
    }
}

/// True once this process has published its own record and its port
/// accepts a loopback connection.
fn own_record_is_live() -> bool {
    let Some(db_path) = DB_PATH.get() else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use tempfile::tempdir;

    fn record(pid: u32, port: u16, started_at_ms: i64) -> BackendDescriptor {
        BackendDescriptor {
            pid,
            port,
            started_at_ms,
            start_marker: None,
        }
    }

    fn record_with_marker(
        pid: u32,
        port: u16,
        started_at_ms: i64,
        start_marker: Option<i64>,
    ) -> BackendDescriptor {
        BackendDescriptor {
            pid,
            port,
            started_at_ms,
            start_marker,
        }
    }

    fn write_record(db_path: &Path, descriptor: &BackendDescriptor) {
        let path = record_path_for(db_path, descriptor.pid);
        std::fs::write(&path, serde_json::to_string(descriptor).unwrap()).unwrap();
    }

    #[test]
    fn each_runtime_gets_its_own_record_next_to_its_database() {
        let db = Path::new("/data/libragent_v2.dev.db");
        assert_eq!(
            record_path_for(db, 4242),
            Path::new("/data/libragent_v2.dev.db.backend.4242.json")
        );
        // The `prod` and `dev` profiles keep separate record sets.
        assert_ne!(
            record_path_for(db, 1).file_name(),
            record_path_for(Path::new("/data/libragent_v2.db"), 1).file_name()
        );
    }

    #[test]
    fn only_live_other_records_are_found_and_dead_ones_are_swept() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record(100, 3030, 100));
        write_record(&db, &record_with_marker(200, 3131, 200, Some(5)));
        write_record(&db, &record(300, 3232, 300));

        // pid 100 is dead, pid 200 is alive on an open port, pid 300 is us.
        let found = find_live_backend_with_probes(
            &db,
            300,
            |pid| Some(pid == 200),
            |_pid| Some(5),
            |port| port == 3131,
            1_000_000_000_000,
        );
        assert_eq!(found, Some(record_with_marker(200, 3131, 200, Some(5))));
        // The dead record was swept; the live and our own records remain.
        assert!(!record_path_for(&db, 100).exists());
        assert!(record_path_for(&db, 200).exists());
        assert!(record_path_for(&db, 300).exists());
    }

    #[test]
    fn the_newest_live_record_wins_when_two_backends_are_up() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record_with_marker(100, 3030, 100, Some(7)));
        write_record(&db, &record_with_marker(200, 3131, 200, Some(7)));

        let found = find_live_backend_with_probes(
            &db,
            1,
            |pid| Some(pid == 100 || pid == 200),
            |_pid| Some(7),
            |port| port == 3030 || port == 3131,
            1_000_000_000_000,
        );
        assert_eq!(found, Some(record_with_marker(200, 3131, 200, Some(7))));
    }

    #[test]
    fn an_unprovable_pid_is_skipped_but_its_record_survives() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record(100, 3030, 100));

        let found = find_live_backend_with_probes(
            &db,
            1,
            |_pid| None,
            |_pid| None,
            |_port| true,
            1_000_000_000_000,
        );
        assert_eq!(found, None);
        assert!(record_path_for(&db, 100).exists());
    }

    #[test]
    fn broken_records_are_skipped_without_sweeping() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        // Unreadable body.
        std::fs::write(&record_path_for(&db, 100), "not json").unwrap();
        // Content pid disagrees with the file name.
        std::fs::write(
            &record_path_for(&db, 102),
            serde_json::to_string(&record(77, 3030, 1)).unwrap(),
        )
        .unwrap();

        let found = find_live_backend_with_probes(
            &db,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| true,
            1_000_000_000_000,
        );
        assert_eq!(found, None);
        assert!(record_path_for(&db, 100).exists());
        assert!(record_path_for(&db, 102).exists());
    }

    #[test]
    fn publish_writes_its_own_record_beside_another_runtime_s() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        let other = record(4242, 3030, 100);
        write_record(&db, &other);

        publish_at(&db, 4040).unwrap();

        let written =
            read_descriptor(&record_path_for(&db, std::process::id())).expect("record written");
        assert_eq!(written.pid, std::process::id());
        assert_eq!(written.port, 4040);
        // The other runtime's record is untouched.
        assert_eq!(read_descriptor(&record_path_for(&db, 4242)), Some(other));
    }

    #[test]
    fn our_own_record_is_not_another_backend() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        publish_at(&db, 3030).unwrap();

        let found = find_live_backend_with_probes(
            &db,
            std::process::id(),
            probe_pid,
            probe_start_marker,
            loopback_port_accepts,
            chrono::Utc::now().timestamp_millis(),
        );
        assert_eq!(found, None);
    }

    /// A real process that stays alive until killed — a stand-in for a
    /// second or third LibrAgent runtime.
    fn spawn_stalling_process() -> std::process::Child {
        let mut command = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        };
        command
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("stalling process")
    }

    fn reap(mut child: std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// The hole the old single-path record had: the second runtime's start
    /// must not hide the first one from a third runtime's recovery guard.
    #[test]
    fn a_third_process_still_finds_the_first_when_a_second_starts() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("libragent_v2.dev.db");

        // Two other live backends: real processes with real listening ports,
        // publishing their own records in startup order.
        let first = spawn_stalling_process();
        let first_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let first_port = first_listener.local_addr().unwrap().port();
        let first_pid = first.id();
        // Real markers of the real processes: a post-marker backend's
        // records prove identity and stay live regardless of age.
        write_record(
            &db,
            &record_with_marker(first_pid, first_port, 100, probe_start_marker(first_pid)),
        );

        let second = spawn_stalling_process();
        let second_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let second_port = second_listener.local_addr().unwrap().port();
        let second_pid = second.id();
        write_record(
            &db,
            &record_with_marker(second_pid, second_port, 200, probe_start_marker(second_pid)),
        );

        // This process is the third runtime guarding its startup recovery.
        let find = || {
            find_live_backend_with_probes(
                &db,
                std::process::id(),
                probe_pid,
                probe_start_marker,
                loopback_port_accepts,
                chrono::Utc::now().timestamp_millis(),
            )
        };

        // The second runtime's start did not hide the first one.
        let found = find().expect("both backends discoverable");
        assert_eq!(found.pid, second_pid);

        // When the second dies, the first is still discoverable.
        reap(second);
        drop(second_listener);
        let found = find().expect("first backend still discoverable");
        assert_eq!(found.pid, first_pid);

        // When the first dies too: no live backend, and both records swept.
        reap(first);
        drop(first_listener);
        assert_eq!(find(), None);
        assert!(!record_path_for(&db, first_pid).exists());
        assert!(!record_path_for(&db, second_pid).exists());
    }

    #[test]
    fn unpublish_removes_own_record_only() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record(100, 3030, 100));
        write_record(&db, &record(200, 3131, 200));

        unpublish_at(&db, 100).unwrap();
        assert!(!record_path_for(&db, 100).exists());
        assert!(record_path_for(&db, 200).exists());
        // Idempotent when already removed.
        unpublish_at(&db, 100).unwrap();
    }

    #[test]
    fn host_chat_finds_its_own_backend_record() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let own = std::process::id();
        write_record(&db, &record(own, port, 1));

        let found = chat_backend_from(
            &db,
            own,
            probe_pid,
            probe_start_marker,
            loopback_port_accepts,
            chrono::Utc::now().timestamp_millis(),
        );
        assert_eq!(found.map(|d| d.port), Some(port));
        // The host is not "another" backend.
        assert!(find_live_backend_with_probes(
            &db,
            own,
            probe_pid,
            probe_start_marker,
            loopback_port_accepts,
            chrono::Utc::now().timestamp_millis(),
        )
        .is_none());
    }

    #[test]
    fn an_unprovable_or_stale_record_is_not_another_live_backend() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record(100, 3030, 1));
        let now_ms = 1_000_000_000_000i64;
        // A pid the probe cannot prove dead counts as nothing: `probe_pid`
        // promises nothing is gated on a record nobody can verify.
        assert!(
            other_backend_record_for(&db, 1, |_pid| None, |_pid| None, |_port| true, now_ms)
                .is_none()
        );
        // A definitively dead pid counts as nothing.
        assert!(other_backend_record_for(
            &db,
            1,
            |_pid| Some(false),
            |_pid| None,
            |_port| true,
            now_ms
        )
        .is_none());
        // Pid reuse: the pid is alive, but the recorded port never answers
        // and the record is older than the startup grace window. As
        // pre-marker residue it is swept outright (#3234).
        assert!(other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| false,
            now_ms
        )
        .is_none());
        assert!(!record_path_for(&db, 100).exists());
    }

    /// Upgrade path for #3234: crash residue from a pre-marker build —
    /// no `startMarker` — whose pid is later reused and whose port
    /// answers (possibly to this very process). It can never prove its
    /// writer, so past the grace window both live-record paths sweep it
    /// instead of leaving `profile_has_other_backend()` stuck true.
    #[test]
    fn a_pre_marker_record_past_the_grace_window_is_swept_as_upgrade_residue() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        let now_ms = 1_000_000_000_000i64;

        write_record(&db, &record(100, 3030, 1));
        let found = find_live_backend_with_probes(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(22),
            |_port| true,
            now_ms,
        );
        assert_eq!(found, None);
        assert!(!record_path_for(&db, 100).exists());

        write_record(&db, &record(100, 3030, 1));
        assert!(other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(22),
            |_port| true,
            now_ms
        )
        .is_none());
        assert!(!record_path_for(&db, 100).exists());
    }

    /// Detection of a real second backend must survive the sweep: a
    /// pre-marker build that is still booting (within the grace window)
    /// counts even though its record can carry no marker at all.
    #[test]
    fn a_pre_marker_record_within_the_grace_window_still_counts() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        let now_ms = 1_700_000_000_000i64;
        write_record(&db, &record(100, 3030, now_ms - 1_000));
        assert_eq!(
            other_backend_record_for(
                &db,
                1,
                |_pid| Some(true),
                |_pid| None,
                |_port| false,
                now_ms
            ),
            Some(record_path_for(&db, 100))
        );
        assert!(record_path_for(&db, 100).exists());
    }

    #[test]
    fn record_identity_rules() {
        assert_eq!(record_identity(Some(1), Some(1)), RecordIdentity::Proven);
        assert_eq!(
            record_identity(Some(1), Some(2)),
            RecordIdentity::ProvenDifferent
        );
        // An old record without a marker, or a platform without the marker
        // probe, proves nothing either way.
        assert_eq!(record_identity(None, Some(2)), RecordIdentity::Unknown);
        assert_eq!(record_identity(Some(1), None), RecordIdentity::Unknown);
        assert_eq!(record_identity(None, None), RecordIdentity::Unknown);
    }

    /// #3234: the live pid answers to `kill(2)` (on Linux even a thread id
    /// of an unrelated process can) and the recorded port accepts — the
    /// current process may itself accept it — yet the start marker proves
    /// the pid now belongs to a different process. Not a live backend, and
    /// swept so it can never block startup recovery again.
    #[test]
    fn a_live_pid_that_is_not_the_record_writer_is_not_live_and_is_swept() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));

        let found = find_live_backend_with_probes(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(22),
            |_port| true,
            1_000_000_000_000,
        );
        assert_eq!(found, None);
        assert!(!record_path_for(&db, 100).exists());

        write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));
        let now_ms = 1_000_000_000_000i64;
        assert!(other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(22),
            |_port| true,
            now_ms
        )
        .is_none());
        assert!(!record_path_for(&db, 100).exists());
    }

    /// The identity check must not weaken detection of a real second
    /// backend: a matching marker keeps a record live.
    #[test]
    fn a_record_marked_by_the_live_pid_owner_counts_as_live() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        write_record(&db, &record_with_marker(100, 3030, 1, Some(11)));

        let found = find_live_backend_with_probes(
            &db,
            1,
            |_pid| Some(true),
            |_pid| Some(11),
            |_port| true,
            1_000_000_000_000,
        );
        assert_eq!(found, Some(record_with_marker(100, 3030, 1, Some(11))));
        assert!(record_path_for(&db, 100).exists());

        let now_ms = 1_000_000_000_000i64;
        assert_eq!(
            other_backend_record_for(
                &db,
                1,
                |_pid| Some(true),
                |_pid| Some(11),
                |_port| true,
                now_ms
            ),
            Some(record_path_for(&db, 100))
        );
        assert!(record_path_for(&db, 100).exists());
    }

    /// A published record's marker must match a fresh probe of the
    /// publishing process, or every self-check would sweep live records.
    /// (On platforms without the marker probe both sides are `None`.)
    #[test]
    fn a_published_record_matches_the_publishing_process() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        publish_at(&db, 4040).unwrap();

        let written =
            read_descriptor(&record_path_for(&db, std::process::id())).expect("record written");
        assert_ne!(
            record_identity(written.start_marker, probe_start_marker(std::process::id())),
            RecordIdentity::ProvenDifferent
        );
    }

    #[test]
    fn a_booting_backend_counts_until_its_grace_window_passes() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("app.db");
        let now_ms = 1_700_000_000_000i64;
        write_record(&db, &record(100, 3030, now_ms - 1_000));
        // Port not answering yet, but the record was published a second ago:
        // that backend may still be binding its HTTP server.
        assert_eq!(
            other_backend_record_for(
                &db,
                1,
                |_pid| Some(true),
                |_pid| None,
                |_port| false,
                now_ms
            ),
            Some(record_path_for(&db, 100))
        );
        // Past the grace window the same record is stale and must not count.
        assert!(other_backend_record_for(
            &db,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| false,
            now_ms + STARTUP_GRACE_MS
        )
        .is_none());
    }

    #[test]
    fn a_different_database_is_not_this_profile() {
        let dir = tempdir().unwrap();
        let primary = dir.path().join("libragent_v2.db");
        let isolated = dir.path().join("other.db");
        write_record(&primary, &record_with_marker(100, 3030, 1, Some(9)));
        let now_ms = 1_000_000_000_000i64;
        assert!(other_backend_record_for(
            &primary,
            1,
            |_pid| Some(true),
            |_pid| Some(9),
            |_port| true,
            now_ms
        )
        .is_some());
        assert!(other_backend_record_for(
            &isolated,
            1,
            |_pid| Some(true),
            |_pid| None,
            |_port| true,
            now_ms
        )
        .is_none());
    }

    /// Serializes tests that read or write the process-global
    /// `HTTP_BIND_ERROR` slot so a parallel test cannot drain it between
    /// `note_http_bind_error` and `take_http_bind_error` (#2823).
    static HTTP_BIND_ERROR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_recorded_bind_error_ends_the_startup_wait_early() {
        // Hold the lock for the whole note -> wait -> take sequence, and
        // drain any leftover slot first so the starting state is exact.
        let _serial = HTTP_BIND_ERROR_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        super::super::take_http_bind_error();
        // With no live record of ours, the startup wait must surface the
        // bind error recorded by the failed HTTP init instead of waiting
        // out the full timeout (#2823).
        super::super::note_http_bind_error("simulated bind failure".to_string());
        let started = Instant::now();
        let err = wait_until_own_record_live(Duration::from_secs(30))
            .expect_err("a recorded bind error must end the wait");
        assert_eq!(err, "simulated bind failure");
        assert!(started.elapsed() < Duration::from_secs(5));
        // The slot is consumed; nothing is left over for a later startup.
        assert!(super::super::take_http_bind_error().is_none());
    }
}
