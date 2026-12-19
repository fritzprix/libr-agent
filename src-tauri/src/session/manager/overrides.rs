//! Per-session workspace override registration for [`SessionManager`]:
//! set, remove, and pre-creation registration (issue #3670 split of
//! `manager.rs`).

use log::info;
use std::path::PathBuf;
use tokio::time::Instant;

use super::super::types::SessionWorkspaceInfo;
use super::SessionManager;

impl SessionManager {
    /// Set a workspace override path for a session
    pub async fn set_workspace_override(
        &self,
        session_id: &str,
        override_path: PathBuf,
    ) -> Result<(), String> {
        let mut pool = self
            .workspace_pool
            .write()
            .map_err(|e| format!("Failed to write workspace pool: {e}"))?;

        if let Some(session_info) = pool.get_mut(session_id) {
            session_info.workspace_override = Some(override_path);
            session_info.last_accessed = Instant::now();
            Ok(())
        } else {
            Err(format!("Session '{session_id}' not found"))
        }
    }

    /// Remove a workspace override path for a session
    pub async fn remove_workspace_override(&self, session_id: &str) -> Result<(), String> {
        let mut pool = self
            .workspace_pool
            .write()
            .map_err(|e| format!("Failed to write workspace pool: {e}"))?;

        if let Some(session_info) = pool.get_mut(session_id) {
            session_info.workspace_override = None;
            session_info.last_accessed = Instant::now();
            Ok(())
        } else {
            Err(format!("Session '{session_id}' not found"))
        }
    }

    /// Register a workspace override path for a session before it is created
    pub async fn register_session_override(
        &self,
        session_id: &str,
        override_path: PathBuf,
    ) -> Result<(), String> {
        // Prepare default path and ensure it exists BEFORE taking the write lock.
        // This is necessary because spawn_blocking().await cannot be called while holding
        // a non-Send RwLockWriteGuard (pool).
        let directory_service = self.directory_service.clone();
        let sid = session_id.to_string();
        let default_path =
            tokio::task::spawn_blocking(move || directory_service.get_workspace_dir(&sid))
                .await
                .map_err(|e| format!("Failed to compute workspace path: {e}"))?;

        let mut pool = self
            .workspace_pool
            .write()
            .map_err(|e| format!("Failed to write workspace pool: {e}"))?;

        // Check if session already exists
        if let Some(session_info) = pool.get_mut(session_id) {
            // Update existing override
            session_info.workspace_override = Some(override_path);
            session_info.last_accessed = Instant::now();
        } else {
            // Register new override for future session
            let workspace_info = SessionWorkspaceInfo {
                session_id: session_id.to_string(),
                workspace_path: default_path,
                workspace_override: Some(override_path),
                created_at: Instant::now(),
                last_accessed: Instant::now(),
                is_template: false,
            };
            pool.insert(session_id.to_string(), workspace_info);
        }

        info!("Registered workspace override for session '{}'", session_id);
        Ok(())
    }
}
