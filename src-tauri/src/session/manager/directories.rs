//! Workspace directory access for [`SessionManager`]: pool-aware directory
//! resolution with lazy hydration, base/log directory helpers, and session
//! listing (issue #3670 split of `manager.rs`).

use log::info;
use std::path::PathBuf;
use tokio::time::Instant;

use super::super::types::SessionWorkspaceInfo;
use super::SessionManager;
use crate::services::SessionDirectoryService;

impl SessionManager {
    pub fn get_session_workspace_dir_by_id(&self, session_id: &str) -> PathBuf {
        // Try to find in pool first to see if there is an override
        if let Ok(pool) = self.workspace_pool.read() {
            if let Some(info) = pool.get(session_id) {
                if let Some(override_path) = &info.workspace_override {
                    return override_path.clone();
                }
                // Also return the standard path if found in pool
                return info.workspace_path.clone();
            }
        }

        // Delegate directory creation/retrieval to service
        let final_dir = self.directory_service.get_workspace_dir(session_id);

        // Lazy load: Add to pool if missing
        if let Ok(mut pool) = self.workspace_pool.write() {
            // Double check inside write lock
            if let Some(info) = pool.get(session_id) {
                if let Some(override_path) = &info.workspace_override {
                    return override_path.clone();
                }
                return info.workspace_path.clone();
            }

            let workspace_info = SessionWorkspaceInfo {
                session_id: session_id.to_string(),
                workspace_path: final_dir.clone(),
                workspace_override: None,
                created_at: Instant::now(),
                last_accessed: Instant::now(),
                is_template: false,
            };
            pool.insert(session_id.to_string(), workspace_info);
            info!("Lazy loaded workspace info for session: {}", session_id);
        }

        final_dir
    }

    pub fn get_base_data_dir(&self) -> &PathBuf {
        self.directory_service.get_base_data_dir()
    }

    pub fn get_logs_dir(&self) -> PathBuf {
        self.directory_service.get_logs_dir()
    }

    // Expose directory service for other services (like cleanup)
    pub fn get_directory_service(&self) -> &SessionDirectoryService {
        &self.directory_service
    }

    /// Default session workspace directory (`{data_dir}/workspaces/<session_id>`),
    /// the SSOT parent of the session plugin store (#2942 D1, revised by the
    /// owner). Deterministic from the session id alone: it never follows a
    /// workspace override, pool hydration, or a workspace change, so session
    /// plugins survive any workspace move.
    pub fn get_session_default_workspace_dir_unverified(&self, session_id: &str) -> PathBuf {
        self.directory_service
            .get_workspace_dir_unverified(session_id)
    }

    /// The session scratch directory
    /// (`{data_dir}/workspaces/<session_id>/.libragent/tmp`, #2946) that the
    /// shell's `TMPDIR` / `TEMP` / `TMP` point at. Like
    /// [`get_session_default_workspace_dir_unverified`](Self::get_session_default_workspace_dir_unverified),
    /// it never follows a workspace override and it goes away with the session.
    pub fn get_session_scratch_dir_unverified(&self, session_id: &str) -> PathBuf {
        self.directory_service
            .get_scratch_dir_unverified(session_id)
    }

    pub fn list_sessions(&self) -> Result<Vec<String>, String> {
        // We still need to read the directory to list sessions, but we use the base path from service
        let workspaces_dir = self
            .directory_service
            .get_base_data_dir()
            .join("workspaces");

        let entries = std::fs::read_dir(&workspaces_dir)
            .map_err(|e| format!("Failed to read workspaces directory: {e}"))?;

        let mut sessions = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
            if entry
                .file_type()
                .map_err(|e| format!("Failed to get file type: {e}"))?
                .is_dir()
            {
                if let Some(name) = entry.file_name().to_str() {
                    // Skip template directories
                    if name != "templates" {
                        sessions.push(name.to_string());
                    }
                }
            }
        }

        sessions.sort();
        Ok(sessions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn default_workspace_dir_never_follows_workspace_override() {
        // #2942 G3.1/G3.6 (owner D1 revised): the session plugin store
        // resolves under the default directory, so it must stay put across
        // override registration, pool hydration, and override cancellation
        // — while the current workspace follows the override.
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("data");
        let manager = SessionManager::new_with_base_dir(base.clone()).unwrap();
        let sid = "session-1";
        let default_dir = base.join("workspaces").join(sid);

        // No override, pool empty: default == current (hydration creates it).
        assert_eq!(
            manager.get_session_default_workspace_dir_unverified(sid),
            default_dir
        );
        assert_eq!(manager.get_session_workspace_dir_by_id(sid), default_dir);
        assert!(default_dir.exists(), "hydration must create the directory");

        let override_dir = temp.path().join("elsewhere");
        std::fs::create_dir_all(&override_dir).unwrap();
        manager
            .register_session_override(sid, override_dir.clone())
            .await
            .unwrap();

        // With override registered: current follows the override (G3.3(a):
        // registration also ensures the default directory exists), while the
        // store parent stays pinned to the default directory.
        assert_eq!(manager.get_session_workspace_dir_by_id(sid), override_dir);
        assert_eq!(
            manager.get_session_default_workspace_dir_unverified(sid),
            default_dir
        );
        assert!(default_dir.exists());

        // After cancel_override: both point back at the default directory.
        manager.remove_workspace_override(sid).await.unwrap();
        assert_eq!(manager.get_session_workspace_dir_by_id(sid), default_dir);
        assert_eq!(
            manager.get_session_default_workspace_dir_unverified(sid),
            default_dir
        );
    }
}
