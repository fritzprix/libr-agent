//! Backend descriptor record type, path conventions, and atomic persistence.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Middle of every record name, between the database file name and the pid.
pub(super) const RECORD_INFIX: &str = ".backend.";

/// Final extension of every record file.
pub(super) const RECORD_SUFFIX: &str = ".json";

/// How long the loopback port probe may take.
pub(super) const PORT_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// How long a freshly published record may still count as a live backend
/// even before its port answers: the window in which the hosting process
/// is still binding its HTTP server. Past it, a record whose port does not
/// answer is stale (crash residue, pid reuse) and must not count forever
/// (#2823).
pub(super) const STARTUP_GRACE_MS: i64 = 30_000;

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

/// Set once at startup, before the HTTP server and recovery start.
pub fn init(db_path: &Path) {
    let _ = DB_PATH.set(db_path.to_path_buf());
}

pub(super) fn db_path() -> Option<&'static PathBuf> {
    DB_PATH.get()
}

/// Filename prefix shared by every record for `db_path`: `<db file>.backend.`.
pub(super) fn record_prefix(db_path: &Path) -> String {
    format!(
        "{}{RECORD_INFIX}",
        db_path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    )
}

/// Extract the pid from a record file name matching `<prefix><pid>.json`.
pub(super) fn parse_record_pid(file_name: &str, prefix: &str) -> Option<u32> {
    file_name
        .strip_prefix(prefix)?
        .strip_suffix(RECORD_SUFFIX)?
        .parse::<u32>()
        .ok()
}

/// Where the record of one pid's runtime on the given database lives.
///
/// Keyed by the database, not the data dir: the `prod` and `dev` profiles
/// share a data dir but are separate backends with separate databases.
pub(super) fn record_path_for(db_path: &Path, pid: u32) -> PathBuf {
    let mut name = db_path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!("{RECORD_INFIX}{pid}{RECORD_SUFFIX}"));
    db_path.with_file_name(name)
}

pub(super) fn read_descriptor(path: &Path) -> Option<BackendDescriptor> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(super) fn publish_at(db_path: &Path, port: u16) -> std::io::Result<()> {
    let descriptor = BackendDescriptor {
        pid: std::process::id(),
        port,
        started_at_ms: chrono::Utc::now().timestamp_millis(),
        start_marker: super::scan::probe_start_marker(std::process::id()),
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
    // Owner-only like the rest of the data directory (#3786/#3785); a hardening
    // failure must not fail the publish.
    let _ = crate::utils::permissions::harden_existing_file(&tmp);
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub(super) fn unpublish_at(db_path: &Path, pid: u32) -> std::io::Result<()> {
    let path = record_path_for(db_path, pid);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}
