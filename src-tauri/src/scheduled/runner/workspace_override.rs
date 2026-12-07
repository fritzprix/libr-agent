//! Workspace override validation and synchronization for scheduled tasks.

use std::path::Path;

use crate::repositories::{ScheduledTaskRepository, UpdateScheduledTaskParams};
use crate::services::WorkspaceService;

fn is_stale_workspace_override(path: &str) -> bool {
    !Path::new(path).is_dir()
}

/// Apply a scheduled task's workspace override onto a session.
///
/// When `workspace_override` is `Some` and the path is stale, clear both the
/// session override and the task field. When it is `None`, behavior depends on
/// `clear_when_absent`:
/// - `true` (task-owned sessions): cancel any session override so config matches
/// - `false` (SESSION callbacks): leave the pinned user session's override alone
pub async fn sync_task_workspace_override(
    repo: &dyn ScheduledTaskRepository,
    task_id: &str,
    task_name: &str,
    session_id: &str,
    workspace_override: Option<&str>,
    clear_when_absent: bool,
) -> Result<(), String> {
    if let Some(path) = workspace_override {
        if is_stale_workspace_override(path) {
            log::warn!(
                "⏰ Scheduled task '{}' ({}) references stale workspace override '{}'; \
                 clearing override and falling back to the default workspace.",
                task_name,
                task_id,
                path
            );
            WorkspaceService::cancel_override(session_id).await?;
            repo.update_scheduled_task(
                task_id,
                UpdateScheduledTaskParams {
                    workspace_override: Some(None),
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| {
                format!(
                    "Failed to clear stale workspace override for scheduled task {}: {}",
                    task_id, e
                )
            })?;
            Ok(())
        } else {
            WorkspaceService::set_override(session_id, path.to_string()).await
        }
    } else if clear_when_absent {
        WorkspaceService::cancel_override(session_id).await
    } else {
        Ok(())
    }
}
