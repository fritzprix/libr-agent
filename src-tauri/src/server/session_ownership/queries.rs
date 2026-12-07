//! Batched list queries (`open_elsewhere_ids`, `live_owned_ids`) and dead-owner sweep.

use sea_orm::{ConnectionTrait, DatabaseConnection, Statement, Value};
use std::collections::{HashMap, HashSet};
use std::io;

use super::identity::stale_before_ms;
use super::liveness::owner_is_dead_with_marker;
use super::store::{store, DELETE_OWNER};

const SELECT_OWNED_MANY_PREFIX: &str = "SELECT session_id, owner_run, owner_pid, owner_started_marker, heartbeat_at FROM session_ownership WHERE session_id IN (";

/// The sessions of `session_ids` that a live process **other than this
/// run** owns — the GUI list view (#2856). One query for the whole page;
/// rows owned by this run are live without a probe, and the liveness
/// probe for foreign rows runs on the blocking pool so a page of sessions
/// never runs its liveness probes on the async runtime (#2856 G1.2).
pub async fn open_elsewhere_ids(session_ids: &[String]) -> HashSet<String> {
    let Some(store) = store() else {
        return HashSet::new();
    };
    let my_run = store.identity.run_id.clone();
    live_owners(
        &store.db,
        &my_run,
        session_ids,
        crate::utils::process::process_is_alive,
    )
    .await
    .into_iter()
    .filter(|(_, owner_run)| owner_run != &my_run)
    .map(|(session_id, _)| session_id)
    .collect()
}

/// The sessions of `session_ids` with **any** live owner — the external
/// Session API caller's view: every session a process holds, including
/// this backend's own (`docs/api/http_api.md`, #2856). A headerless HTTP
/// caller is outside the ownership model, so "open elsewhere" means "held
/// by some live process".
pub async fn live_owned_ids(session_ids: &[String]) -> HashSet<String> {
    let Some(store) = store() else {
        return HashSet::new();
    };
    let my_run = store.identity.run_id.clone();
    live_owners(
        &store.db,
        &my_run,
        session_ids,
        crate::utils::process::process_is_alive,
    )
    .await
    .into_keys()
    .collect()
}

/// One `SELECT ... WHERE session_id IN (...)` for the whole page: returns
/// every session whose row is live. Stale rows are never live (the lock is
/// up for grabs regardless of liveness); rows owned by `my_run` are live
/// without a probe; foreign fresh rows are probed on the blocking pool,
/// and a probe that cannot prove death keeps the row live (#2823).
///
/// Rows whose owner is *positively proved* gone are deleted here (guarded
/// on the observed `owner_run`), so the same dead pid is not probed again
/// on every later render or start (#2882).
pub(super) async fn live_owners(
    db: &DatabaseConnection,
    my_run: &str,
    session_ids: &[String],
    is_alive: fn(u32) -> io::Result<bool>,
) -> HashMap<String, String> {
    if session_ids.is_empty() {
        return HashMap::new();
    }
    let placeholders = vec!["?"; session_ids.len()].join(", ");
    let sql = format!("{SELECT_OWNED_MANY_PREFIX}{placeholders})");
    let values: Vec<Value> = session_ids
        .iter()
        .map(|session_id| Value::from(session_id.as_str()))
        .collect();
    let stmt = Statement::from_sql_and_values(db.get_database_backend(), sql, values);
    let rows = match db.query_all(stmt).await {
        Ok(rows) => rows,
        Err(e) => {
            log::warn!("session ownership list read failed: {e}");
            return HashMap::new();
        }
    };

    let cutoff = stale_before_ms();
    let mut live: HashMap<String, String> = HashMap::new();
    let mut probes: Vec<(String, String, u32, i64)> = Vec::new();
    for row in &rows {
        let parsed = (
            row.try_get::<String>("", "session_id"),
            row.try_get::<String>("", "owner_run"),
            row.try_get::<i64>("", "owner_pid"),
            row.try_get::<i64>("", "owner_started_marker"),
            row.try_get::<i64>("", "heartbeat_at"),
        );
        let (Ok(session_id), Ok(owner_run), Ok(owner_pid), Ok(started_marker), Ok(heartbeat_at)) =
            parsed
        else {
            log::warn!("session ownership list row failed to parse; treated as not live");
            continue;
        };
        if heartbeat_at <= cutoff {
            continue; // heartbeat lapsed: the lock is up for grabs regardless of liveness
        }
        if owner_run == my_run {
            live.insert(session_id, owner_run); // our own rows need no probe (#2856 G1.2)
            continue;
        }
        // Foreign rows start live; the probe below removes them only on
        // proven death (#2823). A pid that cannot name a process is a
        // broken row: not live, so it is simply never inserted.
        if let Ok(pid) = u32::try_from(owner_pid) {
            live.insert(session_id.clone(), owner_run.clone());
            probes.push((session_id, owner_run, pid, started_marker));
        }
    }

    if !probes.is_empty() {
        // The probe is a synchronous `kill(2)` syscall (Linux/macOS) or
        // process handle open (Windows): work that must stay off the async
        // runtime (#2856 G1.2). A join failure proves no death, so the
        // rows stay live (#2823).
        let dead: Vec<(String, String)> = tokio::task::spawn_blocking(move || {
            probes
                .into_iter()
                .filter(|(_, _, pid, marker)| owner_is_dead_with_marker(*pid, *marker, is_alive))
                .map(|(session_id, owner_run, _, _)| (session_id, owner_run))
                .collect()
        })
        .await
        .unwrap_or_default();
        for (session_id, owner_run) in dead {
            live.remove(&session_id);
            // #2882: a proven-dead row left in the database is probed again
            // on every later render and every start. Remove it once. The
            // delete is guarded on the `owner_run` observed above, so a
            // takeover that replaced the row since then is left untouched.
            let stmt = Statement::from_sql_and_values(
                db.get_database_backend(),
                DELETE_OWNER,
                [
                    Value::from(session_id.as_str()),
                    Value::from(owner_run.as_str()),
                ],
            );
            if let Err(error) = db.execute(stmt).await {
                log::warn!("session ownership dead-owner sweep failed: {error}");
            }
        }
    }
    live
}
