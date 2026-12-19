use crate::repositories::session_repository::SessionRepository as SessionRepositoryTrait;
use crate::repositories::MessageRepository;
use crate::search::index_storage::delete_index;
use crate::services::ScheduledTaskService;
use crate::state::get_scheduled_task_repository;
use log::{error, info};

pub struct SessionCleanupService;

impl SessionCleanupService {
    /// Attempts to fully remove a session, performing best-effort cleanup of auxiliary
    /// resources before removing its workspace. Auxiliary cleanup failures are logged
    /// and do not prevent the session workspace from being removed.
    pub async fn remove_session_complete(session_id: &str) -> Result<(), String> {
        let message_repo = crate::state::get_message_repository();

        // Best-effort cleanup: log inside `cleanup_auxiliary_resources` and continue
        let _ = Self::cleanup_auxiliary_resources(session_id, message_repo).await;
        Self::cleanup_docker_runtime(session_id).await;

        let session_manager = crate::session::get_session_manager()
            .map_err(|e| format!("Failed to get session manager: {e}"))?;

        session_manager
            .remove_session(session_id)
            .await
            .map_err(|e| format!("Failed to remove session workspace: {e}"))?;

        Ok(())
    }

    /// Remove auxiliary resources for a session:
    /// 1. Search Index (Filesystem)
    /// 2. Database Metadata (SQL)
    ///
    /// Note: This does NOT remove the workspace directory or update the session pool.
    /// The caller must handle that via SessionManager or DirectoryService.
    pub async fn cleanup_auxiliary_resources(
        session_id: &str,
        message_repo: &impl MessageRepository,
    ) -> Result<(), String> {
        info!("🗑️  Cleaning up auxiliary resources for session: {session_id}");

        // Step 1: Delete BM25 search index file
        if let Err(e) = delete_index(session_id) {
            error!("Failed to delete search index for session {session_id}: {e}");
            // Continue with removal even if index deletion fails (best-effort)
        } else {
            info!("✅ Deleted search index for session: {session_id}");
        }

        // Step 2: Delete index metadata from database
        if let Err(e) = message_repo.delete_index_metadata(session_id).await {
            error!("Failed to delete index metadata for session {session_id}: {e}");
            // Continue with removal even if metadata deletion fails (best-effort)
        } else {
            info!("✅ Deleted index metadata for session: {session_id}");
        }

        Ok(())
    }

    /// Recursively collect all descendant session IDs (children, grandchildren, etc.)
    pub async fn collect_descendant_ids(session_id: &str) -> Result<Vec<String>, String> {
        let session_repo = crate::state::get_session_repository();
        let mut all_descendants = Vec::new();
        let mut queue = vec![session_id.to_string()];

        while let Some(current_id) = queue.pop() {
            let children = session_repo
                .get_child_session_ids(&current_id)
                .await
                .map_err(|e| format!("Failed to get children for {}: {}", current_id, e))?;

            for child_id in children {
                all_descendants.push(child_id.clone());
                queue.push(child_id);
            }
        }

        Ok(all_descendants)
    }

    /// Delete workspace directory for a session
    pub async fn delete_session_workspace(session_id: &str) -> Result<(), String> {
        Self::cleanup_docker_runtime(session_id).await;

        match crate::session::get_session_manager() {
            Ok(manager) => {
                // Ensure workspace is loaded into pool if not already
                let _ = manager.get_session_workspace_dir_by_id(session_id);

                if let Err(e) = manager.remove_session(session_id).await {
                    log::warn!(
                        "Failed to remove workspace for session {}: {}",
                        session_id,
                        e
                    );
                }
            }
            Err(e) => {
                log::warn!("Failed to get session manager for workspace cleanup: {}", e);
            }
        }
        Ok(())
    }

    async fn cleanup_docker_runtime(session_id: &str) {
        let session_repo = crate::state::get_session_repository();
        let session = match session_repo.get_session(session_id).await {
            Ok(Some(session)) => session,
            Ok(None) => return,
            Err(error) => {
                log::warn!(
                    "Failed to load session {} for Docker runtime cleanup: {}",
                    session_id,
                    error
                );
                return;
            }
        };

        if let Err(error) =
            crate::services::WorkspaceRuntimeManager::remove_runtime_for_session(&session).await
        {
            log::warn!(
                "Failed to remove Docker runtime for session {}: {}",
                session_id,
                error
            );
        }
    }

    /// Delete an agent session data cascade
    ///
    /// **Cascade Philosophy:** "When a parent is deleted, its children are also deleted"
    /// - DB-level CASCADE automatically deletes child session records
    /// - Manually deletes workspace directories for all descendants before DB deletion
    pub async fn delete_session_data_cascade(
        session_id: &str,
        descendant_ids: &[String],
    ) -> Result<(), String> {
        for descendant_id in descendant_ids {
            Self::delete_session_workspace(descendant_id).await?;

            if let Err(e) = delete_index(descendant_id) {
                log::warn!(
                    "Failed to delete search index for descendant {}: {}",
                    descendant_id,
                    e
                );
            }
        }

        Self::delete_session_workspace(session_id).await?;

        if let Err(e) = delete_index(session_id) {
            log::warn!(
                "Failed to delete search index for session {}: {}",
                session_id,
                e
            );
        }

        let mut session_ids = vec![session_id.to_string()];
        // Descendants are removed by a single `delete_session(parent)` DB cascade, not via
        // per-child cleanup. Include their IDs here so pinned SESSION callbacks are removed
        // before those session rows disappear.
        session_ids.extend(descendant_ids.iter().cloned());
        if let Err(e) = ScheduledTaskService::delete_session_scheduled_tasks_for_sessions(
            get_scheduled_task_repository(),
            &session_ids,
        )
        .await
        {
            log::warn!(
                "Failed to delete session scheduled callbacks for {}: {}",
                session_id,
                e
            );
        }

        let session_repo = crate::state::get_session_repository();
        session_repo
            .delete_session(session_id)
            .await
            .map_err(|e| format!("Failed to delete session metadata: {}", e))?;

        Ok(())
    }

    /// Delete only this session data, leaving children as orphaned top-level sessions.
    pub async fn delete_session_data_only(session_id: &str) -> Result<Vec<String>, String> {
        // #3636: children survive this delete, so hand the shared default
        // workspace directory to every surviving sharer before it is removed.
        if let Ok(manager) = crate::session::get_session_manager() {
            manager.transfer_shared_workspace(session_id, &[]).await;
        }

        Self::delete_session_workspace(session_id).await?;

        if let Err(e) = delete_index(session_id) {
            log::warn!(
                "Failed to delete search index for session {}: {}",
                session_id,
                e
            );
        }

        if let Err(e) = ScheduledTaskService::delete_session_scheduled_tasks_for_sessions(
            get_scheduled_task_repository(),
            &[session_id.to_string()],
        )
        .await
        {
            log::warn!(
                "Failed to delete session scheduled callbacks for {}: {}",
                session_id,
                e
            );
        }

        let session_repo = crate::state::get_session_repository();

        let orphaned_ids = session_repo
            .get_child_session_ids(session_id)
            .await
            .map_err(|e| format!("Failed to get child session ids: {}", e))?;

        session_repo
            .orphan_and_delete_session(session_id)
            .await
            .map_err(|e| format!("Failed to delete session metadata: {}", e))?;

        Ok(orphaned_ids)
    }
}
