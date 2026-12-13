//! Process-wide ownership store and atomic claim / takeover / release SQL.

use once_cell::sync::Lazy;
use sea_orm::{ConnectionTrait, DatabaseConnection, Statement, Value};
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use super::identity::{
    current_identity, now_ms, stale_before_ms, RunIdentity, OPEN_ELSEWHERE_MESSAGE,
};
use super::liveness::{owner_is_dead_with, row_is_live, OwnerRow};

const SELECT_OWNER: &str =
    "SELECT owner_run, owner_pid, owner_started_marker, heartbeat_at FROM session_ownership WHERE session_id = ?";
pub(super) const INSERT_OWNER: &str = "INSERT INTO session_ownership (session_id, owner_run, owner_pid, owner_started_marker, heartbeat_at) VALUES (?, ?, ?, ?, ?) ON CONFLICT(session_id) DO NOTHING";
const TAKEOVER_OWNER: &str = "UPDATE session_ownership SET owner_run = ?, owner_pid = ?, owner_started_marker = ?, heartbeat_at = ? WHERE session_id = ? AND owner_run = ?";
const REFRESH_OWNER: &str =
    "UPDATE session_ownership SET heartbeat_at = ? WHERE session_id = ? AND owner_run = ?";
pub(super) const DELETE_OWNER: &str =
    "DELETE FROM session_ownership WHERE session_id = ? AND owner_run = ?";

pub(super) struct Store {
    pub db: DatabaseConnection,
    pub identity: RunIdentity,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// Sessions this process believes it owns. The heartbeat compares this set
/// with the database to notice locks that were taken over.
pub(super) static CLAIMED: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

async fn read_owner(db: &DatabaseConnection, session_id: &str) -> Result<Option<OwnerRow>, String> {
    let backend = db.get_database_backend();
    let stmt = Statement::from_sql_and_values(backend, SELECT_OWNER, [Value::from(session_id)]);
    let row = db
        .query_one(stmt)
        .await
        .map_err(|e| format!("session ownership read failed: {e}"))?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(OwnerRow {
        owner_run: row
            .try_get::<String>("", "owner_run")
            .map_err(|e| format!("session ownership row unreadable: {e}"))?,
        owner_pid: row
            .try_get::<i64>("", "owner_pid")
            .map_err(|e| format!("session ownership row unreadable: {e}"))?,
        owner_started_marker: row
            .try_get::<i64>("", "owner_started_marker")
            .map_err(|e| format!("session ownership row unreadable: {e}"))?,
        heartbeat_at: row
            .try_get::<i64>("", "heartbeat_at")
            .map_err(|e| format!("session ownership row unreadable: {e}"))?,
    }))
}

fn note_claim(who: &RunIdentity, session_id: &str) {
    if STORE
        .get()
        .is_some_and(|store| store.identity.run_id == who.run_id)
    {
        CLAIMED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(session_id.to_string());
    }
}

/// Claim `session_id` for `who` with a conditional atomic update:
///
/// - unowned, or already owned by `who`: the row is inserted or refreshed;
/// - owned by a stale owner (heartbeat lapsed, pid gone, pid reused): the
///   takeover `UPDATE ... WHERE owner_run = <observed>` either lands on
///   the row we saw or loses to a concurrent claimer and retries;
/// - owned by a different live process: `Err` with
///   [`OPEN_ELSEWHERE_MESSAGE`].
pub async fn claim_by(
    db: &DatabaseConnection,
    who: &RunIdentity,
    session_id: &str,
) -> Result<(), String> {
    // Bounded so sustained contention ends with a refusal rather than a spin.
    for _ in 0..3 {
        let row = read_owner(db, session_id).await?;
        match row {
            None => {
                let stmt = Statement::from_sql_and_values(
                    db.get_database_backend(),
                    INSERT_OWNER,
                    [
                        Value::from(session_id),
                        Value::from(who.run_id.as_str()),
                        Value::from(who.pid as i64),
                        Value::from(who.started_marker),
                        Value::from(now_ms()),
                    ],
                );
                let result = db
                    .execute(stmt)
                    .await
                    .map_err(|e| format!("session ownership claim failed: {e}"))?;
                if result.rows_affected() == 1 {
                    note_claim(who, session_id);
                    return Ok(());
                }
                continue; // lost the insert race; re-read and re-decide
            }
            Some(row) if row.owner_run == who.run_id => {
                let stmt = Statement::from_sql_and_values(
                    db.get_database_backend(),
                    REFRESH_OWNER,
                    [
                        Value::from(now_ms()),
                        Value::from(session_id),
                        Value::from(who.run_id.as_str()),
                    ],
                );
                db.execute(stmt)
                    .await
                    .map_err(|e| format!("session ownership refresh failed: {e}"))?;
                note_claim(who, session_id);
                return Ok(());
            }
            Some(row)
                if row.heartbeat_at <= stale_before_ms()
                    || owner_is_dead_with(&row, crate::utils::process::process_is_alive) =>
            {
                let stmt = Statement::from_sql_and_values(
                    db.get_database_backend(),
                    TAKEOVER_OWNER,
                    [
                        Value::from(who.run_id.as_str()),
                        Value::from(who.pid as i64),
                        Value::from(who.started_marker),
                        Value::from(now_ms()),
                        Value::from(session_id),
                        Value::from(row.owner_run.as_str()),
                    ],
                );
                let result = db
                    .execute(stmt)
                    .await
                    .map_err(|e| format!("session ownership takeover failed: {e}"))?;
                if result.rows_affected() == 1 {
                    note_claim(who, session_id);
                    return Ok(());
                }
                continue; // the row changed under us; re-read and re-decide
            }
            Some(_) => {
                return Err(format!("Session {} {}", session_id, OPEN_ELSEWHERE_MESSAGE));
            }
        }
    }
    Err(format!("Session {} {}", session_id, OPEN_ELSEWHERE_MESSAGE))
}

/// Live owner run id of `session_id` in `db`, if any.
pub async fn owner_of(db: &DatabaseConnection, session_id: &str) -> Option<String> {
    read_owner(db, session_id)
        .await
        .ok()
        .flatten()
        .filter(row_is_live)
        .map(|row| row.owner_run)
}

/// Free `session_id` for `who` if it still owns the row.
pub async fn release_by(db: &DatabaseConnection, who: &RunIdentity, session_id: &str) {
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        DELETE_OWNER,
        [Value::from(session_id), Value::from(who.run_id.as_str())],
    );
    if let Err(error) = db.execute(stmt).await {
        log::warn!("Session ownership release failed: {error}");
    }
    CLAIMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .remove(session_id);
}

/// Start the per-process ownership guard with `db` and a fresh run
/// identity. Called once when the backend HTTP server starts; a process
/// that never starts a server (headless `libragent-cli`) never initializes
/// ownership and claims nothing.
pub fn init(db: DatabaseConnection) {
    init_with(db, current_identity());
}

pub(super) fn init_with(db: DatabaseConnection, identity: RunIdentity) {
    let _ = STORE.set(Store { db, identity });
}

pub(super) fn store() -> Option<&'static Store> {
    STORE.get()
}

/// Claim `session_id` for this process. Ok when this module is
/// uninitialized (headless, or before the backend server starts):
/// ownership does not apply there (#2856).
pub async fn claim(session_id: &str) -> Result<(), String> {
    let Some(store) = store() else {
        return Ok(());
    };
    claim_by(&store.db, &store.identity, session_id).await
}

/// Live owner run id of `session_id`, if any.
pub async fn owner(session_id: &str) -> Option<String> {
    let store = store()?;
    owner_of(&store.db, session_id).await
}

/// Drop this process's ownership of one session. Used when opening a
/// brand-new session fails after its claim, so no row outlives a session
/// that was never created.
pub async fn release_session(session_id: &str) {
    let Some(store) = store() else { return };
    release_by(&store.db, &store.identity, session_id).await;
}
