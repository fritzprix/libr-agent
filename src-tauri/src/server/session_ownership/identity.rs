//! Run identity, stale/heartbeat timing constants, and HTTP attachment-header refusal.

use std::time::Duration;

/// Exact refusal wording the GUI shows when entry is refused (#2759).
pub const OPEN_ELSEWHERE_MESSAGE: &str = "is open in another process";

/// A ready-made HTTP refusal: status code and body message.
pub type HttpRefusal = (warp::http::StatusCode, String);

const ATTACHMENT_HEADER_REMOVED: &str =
    "x-frontend-attachment is not supported; attachment registry removed";

/// Refuse any HTTP caller that sends an `x-frontend-attachment` header (#2854).
///
/// - No header: external caller; the request continues and claims nothing.
/// - Any header value: `400` — cross-process attachment registration is gone;
///   only the in-process host may own sessions.
pub fn reject_attachment_header(header: Option<&str>) -> Result<(), HttpRefusal> {
    match header {
        None => Ok(()),
        Some(_) => Err((
            warp::http::StatusCode::BAD_REQUEST,
            ATTACHMENT_HEADER_REMOVED.to_string(),
        )),
    }
}

/// How often the backend refreshes the heartbeats of the sessions it owns.
pub const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(5);

/// A claimed row whose heartbeat is older than this is stale: the next
/// claimer takes it over.
pub const STALE_AFTER: Duration = Duration::from_secs(15);

/// Identity of one backend process run: the actor that owns sessions in
/// the database. `started_marker` is the OS process start marker (see
/// [`crate::utils::process::process_start_marker`] — platform units, only
/// equality is meaningful), so a row whose pid the OS later reuses is
/// detected instead of trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunIdentity {
    pub run_id: String,
    pub pid: u32,
    pub started_marker: i64,
}

pub(super) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(super) fn current_identity() -> RunIdentity {
    let pid = std::process::id();
    RunIdentity {
        run_id: uuid::Uuid::new_v4().to_string(),
        pid,
        started_marker: crate::utils::process::process_start_marker(pid).unwrap_or(0),
    }
}

/// Milliseconds timestamp before which an ownership heartbeat counts as
/// stale, derived from [`STALE_AFTER`]. Single source of truth for the rule
/// so other readers (e.g. the headless write-back) cannot drift.
pub fn stale_before_ms() -> i64 {
    now_ms() - STALE_AFTER.as_millis() as i64
}
