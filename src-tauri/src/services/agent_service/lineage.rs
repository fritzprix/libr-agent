use crate::agent::types::{CreateSessionRequest, SessionLineageMeta};
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::SessionMetadata;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::RwLock as TokioRwLock;

pub static SESSION_LINEAGE: OnceLock<TokioRwLock<HashMap<String, SessionLineageMeta>>> =
    OnceLock::new();
static PARENT_SPAWN_LOCKS: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

pub fn lineage_store() -> &'static TokioRwLock<HashMap<String, SessionLineageMeta>> {
    SESSION_LINEAGE.get_or_init(|| TokioRwLock::new(HashMap::new()))
}

fn parent_spawn_locks() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    PARENT_SPAWN_LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub async fn acquire_parent_spawn_guard(
    parent_session_id: Option<&str>,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    let parent_session_id = parent_session_id?;
    let lock = {
        let mut locks = parent_spawn_locks()
            .lock()
            .expect("parent spawn lock map should not be poisoned");
        locks
            .entry(parent_session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };

    Some(lock.lock_owned().await)
}

pub async fn remove_lineage(session_id: &str) {
    lineage_store().write().await.remove(session_id);
    match parent_spawn_locks().lock() {
        Ok(mut locks) => {
            locks.remove(session_id);
        }
        Err(error) => {
            log::warn!(
                "Failed to clean parent spawn lock entry for {}: {}",
                session_id,
                error
            );
        }
    }
}

pub fn normalize_explicit_org(
    org_id: Option<String>,
    org_name: Option<String>,
    org_root_session_id: Option<String>,
) -> Result<Option<(String, String, String)>, String> {
    match (org_id, org_name, org_root_session_id) {
        (None, None, None) => Ok(None),
        (Some(org_id), Some(org_name), Some(org_root_session_id)) => {
            let org_id = org_id.trim().to_string();
            let org_name = org_name.trim().to_string();
            let org_root_session_id = org_root_session_id.trim().to_string();

            if org_id.is_empty() || org_name.is_empty() || org_root_session_id.is_empty() {
                return Err(
                    "Explicit org metadata must include non-empty orgId, orgName, and orgRootSessionId together"
                        .to_string(),
                );
            }

            Ok(Some((org_id, org_name, org_root_session_id)))
        }
        _ => Err(
            "Explicit org metadata must include orgId, orgName, and orgRootSessionId together"
                .to_string(),
        ),
    }
}

pub fn resolve_child_session_model_provider(
    requested_model: Option<String>,
    requested_provider: Option<String>,
    parent_session: Option<&SessionMetadata>,
) -> Result<(Option<String>, Option<String>), String> {
    let inherited_model = parent_session.map(|session| session.model.clone());
    let inherited_provider = parent_session.map(|session| session.provider.clone());

    if parent_session.is_none() && (requested_model.is_some() != requested_provider.is_some()) {
        return Err(
            "Child session model/provider override must include both model and provider when no parent session is available for inheritance"
                .to_string(),
        );
    }

    Ok((
        requested_model.or(inherited_model),
        requested_provider.or(inherited_provider),
    ))
}

pub async fn resolve_spawn_lineage(
    session_id: &str,
    request: &CreateSessionRequest,
    explicit_org: Option<&(String, String, String)>,
) -> Result<SessionLineageMeta, String> {
    if let Some(parent_id) = request.parent_session_id.as_deref() {
        return resolve_child_lineage_with_limits(
            parent_id,
            request.max_depth,
            request.max_fanout,
            explicit_org,
        )
        .await;
    }

    Ok(SessionLineageMeta {
        parent_session_id: None,
        lineage_id: session_id.to_string(),
        depth: 0,
        max_depth: request.max_depth,
        max_fanout: request.max_fanout,
        org_id: explicit_org.map(|(org_id, _, _)| org_id.clone()),
        org_name: explicit_org.map(|(_, org_name, _)| org_name.clone()),
        org_root_session_id: explicit_org
            .map(|(_, _, org_root_session_id)| org_root_session_id.clone()),
    })
}

/// Child lineage for a fork of `parent_id` with no per-request limit override
/// (#3655 G1.1). Resolves through the same path as a normal spawn, so a fork
/// inherits the parent's `max_depth` / `max_fanout`, is rejected at the limit,
/// and gets `parent.depth + 1`.
pub async fn resolve_fork_lineage(parent_id: &str) -> Result<SessionLineageMeta, String> {
    resolve_child_lineage_with_limits(parent_id, None, None, None).await
}

async fn resolve_child_lineage_with_limits(
    parent_id: &str,
    requested_max_depth: Option<u32>,
    requested_max_fanout: Option<u32>,
    explicit_org: Option<&(String, String, String)>,
) -> Result<SessionLineageMeta, String> {
    // Clone parent fields under the read lock, then drop before any await
    // (SQLite child-count query inside `build_child_lineage_meta`).
    let cached_seed = {
        let store = lineage_store().read().await;
        store.get(parent_id).map(|parent_meta| ChildLineageSeed {
            parent_id: parent_id.to_string(),
            lineage_id: parent_meta.lineage_id.clone(),
            parent_depth: parent_meta.depth,
            inherited_max_depth: parent_meta.max_depth,
            inherited_max_fanout: parent_meta.max_fanout,
        })
    };

    if let Some(seed) = cached_seed {
        return build_child_lineage_meta(
            seed,
            requested_max_depth,
            requested_max_fanout,
            explicit_org,
        )
        .await;
    }

    let session_repo = crate::state::get_session_repository();
    let parent_meta = session_repo.get_session(parent_id).await.ok().flatten();
    let parent_depth = parent_meta.as_ref().and_then(|m| m.depth).unwrap_or(0);
    let parent_lineage_id = parent_meta
        .as_ref()
        .and_then(|m| m.lineage_id.clone())
        .unwrap_or_else(|| parent_id.to_string());
    let inherited_max_depth = parent_meta.as_ref().and_then(|m| m.max_depth);
    let inherited_max_fanout = parent_meta.as_ref().and_then(|m| m.max_fanout);

    build_child_lineage_meta(
        ChildLineageSeed {
            parent_id: parent_id.to_string(),
            lineage_id: parent_lineage_id,
            parent_depth,
            inherited_max_depth,
            inherited_max_fanout,
        },
        requested_max_depth,
        requested_max_fanout,
        explicit_org,
    )
    .await
}

struct ChildLineageSeed {
    parent_id: String,
    lineage_id: String,
    parent_depth: u32,
    inherited_max_depth: Option<u32>,
    inherited_max_fanout: Option<u32>,
}

async fn build_child_lineage_meta(
    seed: ChildLineageSeed,
    requested_max_depth: Option<u32>,
    requested_max_fanout: Option<u32>,
    explicit_org: Option<&(String, String, String)>,
) -> Result<SessionLineageMeta, String> {
    let ChildLineageSeed {
        parent_id,
        lineage_id,
        parent_depth,
        inherited_max_depth,
        inherited_max_fanout,
    } = seed;
    let effective_max_depth = requested_max_depth.or(inherited_max_depth);
    let effective_max_fanout = requested_max_fanout.or(inherited_max_fanout);
    let next_depth = parent_depth.saturating_add(1);
    let child_count = crate::state::get_session_repository()
        .get_child_session_ids(&parent_id)
        .await
        .map(|children| children.len())
        .unwrap_or(0);

    if let Some(limit) = effective_max_depth {
        if next_depth > limit {
            return Err(format!(
                "Depth limit exceeded: next depth {} > maxDepth {}",
                next_depth, limit
            ));
        }
    }

    if let Some(limit) = effective_max_fanout {
        if child_count >= limit as usize {
            return Err(format!(
                "Fanout limit exceeded: parent has {} children, maxFanout is {}",
                child_count, limit
            ));
        }
    }

    Ok(SessionLineageMeta {
        parent_session_id: Some(parent_id),
        lineage_id,
        depth: next_depth,
        max_depth: effective_max_depth,
        max_fanout: effective_max_fanout,
        org_id: explicit_org.map(|(org_id, _, _)| org_id.clone()),
        org_name: explicit_org.map(|(_, org_name, _)| org_name.clone()),
        org_root_session_id: explicit_org
            .map(|(_, _, org_root_session_id)| org_root_session_id.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::lifecycle::creation::test_support::init_isolated_test_env;
    use crate::repositories::SqliteSessionRepository;
    use crate::state;

    async fn setup_state() {
        let env = init_isolated_test_env().await;
        let connection = env.db.as_ref().clone();
        state::set_database_connection(connection.clone());
        state::set_session_repository(SqliteSessionRepository::new(connection.clone()));
    }

    fn meta(
        parent_id: Option<&str>,
        lineage_id: &str,
        depth: u32,
        max_depth: Option<u32>,
        max_fanout: Option<u32>,
    ) -> SessionLineageMeta {
        SessionLineageMeta {
            parent_session_id: parent_id.map(|id| id.to_string()),
            lineage_id: lineage_id.to_string(),
            depth,
            max_depth,
            max_fanout,
            org_id: None,
            org_name: None,
            org_root_session_id: None,
        }
    }

    /// #3655 G1.1: a fork child sits one level below its parent and shares the
    /// parent's lineage.
    #[tokio::test]
    async fn resolve_fork_lineage_increments_depth_from_cached_parent() {
        setup_state().await;
        lineage_store().write().await.insert(
            "parent-depth".to_string(),
            meta(Some("root"), "parent-depth", 2, None, None),
        );

        let child = resolve_fork_lineage("parent-depth")
            .await
            .expect("child lineage");
        assert_eq!(child.depth, 3);
        assert_eq!(child.lineage_id, "parent-depth");
        assert_eq!(child.parent_session_id.as_deref(), Some("parent-depth"));
    }

    #[tokio::test]
    async fn resolve_fork_lineage_rejects_at_max_depth() {
        setup_state().await;
        lineage_store().write().await.insert(
            "parent-deep".to_string(),
            meta(Some("root"), "parent-deep", 5, Some(5), None),
        );

        let error = resolve_fork_lineage("parent-deep")
            .await
            .expect_err("depth limit");
        assert!(error.contains("Depth limit exceeded"), "{error}");
    }

    #[tokio::test]
    async fn resolve_fork_lineage_rejects_at_max_fanout() {
        setup_state().await;
        let session_repo = state::get_session_repository();
        let parent = SessionMetadata::test_fixture("parent-fan");
        session_repo
            .upsert_session(&parent)
            .await
            .expect("parent row");
        let mut child_row = SessionMetadata::test_fixture("child-1");
        child_row.parent_session_id = Some("parent-fan".to_string());
        session_repo
            .upsert_session(&child_row)
            .await
            .expect("child row");
        lineage_store().write().await.insert(
            "parent-fan".to_string(),
            meta(None, "parent-fan", 0, None, Some(1)),
        );

        let error = resolve_fork_lineage("parent-fan")
            .await
            .expect_err("fanout limit");
        assert!(error.contains("Fanout limit exceeded"), "{error}");
    }
}
