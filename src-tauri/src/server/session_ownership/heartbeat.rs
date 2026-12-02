//! Background heartbeat loop refreshing owned rows and detecting takeovers.

use sea_orm::{ConnectionTrait, DatabaseConnection, Statement, Value};
use std::collections::HashSet;
use std::sync::Arc;

use crate::agent::AgentSessionManager;

use super::identity::{now_ms, HEARTBEAT_INTERVAL};
use super::store::{store, CLAIMED};

const HEARTBEAT_RUN: &str = "UPDATE session_ownership SET heartbeat_at = ? WHERE owner_run = ?";
const SELECT_OWNED: &str = "SELECT session_id FROM session_ownership WHERE owner_run = ?";

/// One heartbeat tick: refresh the heartbeats of every row this run owns,
/// then return the sessions from the local claimed set that the database
/// no longer credits to this run — those locks were taken over (or the
/// sessions were deleted), so the caller stops the local runs.
pub(crate) async fn heartbeat_once(
    db: &DatabaseConnection,
    run_id: &str,
) -> Result<Vec<String>, String> {
    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        HEARTBEAT_RUN,
        [Value::from(now_ms()), Value::from(run_id)],
    );
    db.execute(stmt)
        .await
        .map_err(|e| format!("session ownership heartbeat failed: {e}"))?;

    let stmt = Statement::from_sql_and_values(
        db.get_database_backend(),
        SELECT_OWNED,
        [Value::from(run_id)],
    );
    let rows = db
        .query_all(stmt)
        .await
        .map_err(|e| format!("session ownership heartbeat read failed: {e}"))?;
    let owned: HashSet<String> = rows
        .iter()
        .filter_map(|row| row.try_get::<String>("", "session_id").ok())
        .collect();

    let mut claimed = CLAIMED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let lost: Vec<String> = claimed.difference(&owned).cloned().collect();
    for session_id in &lost {
        claimed.remove(session_id);
    }
    Ok(lost)
}

/// Refresh owned heartbeats and stop sessions whose locks were taken over.
/// Spawns the loop for the initialized store; a no-op before [`super::init`].
pub fn spawn_heartbeat_loop(manager: Arc<AgentSessionManager>) {
    let Some(store) = store() else { return };
    let db = store.db.clone();
    let run_id = store.identity.run_id.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(HEARTBEAT_INTERVAL).await;
            match heartbeat_once(&db, &run_id).await {
                Ok(lost) => {
                    for session_id in lost {
                        log::warn!(
                            "Session ownership of {session_id} was taken over (#2856); stopping the local session"
                        );
                        if let Err(error) = manager.terminate_session(session_id.clone()).await {
                            log::debug!("Stopping taken-over session {session_id} failed: {error}");
                        }
                    }
                }
                Err(error) => log::warn!("Session ownership heartbeat failed: {error}"),
            }
        }
    });
}
