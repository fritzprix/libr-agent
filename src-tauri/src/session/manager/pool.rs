//! Workspace-pool lifecycle for [`SessionManager`]: template pre-allocation,
//! pooled-session checkout with rename, pool reads, and stats (issue #3670
//! split of `manager.rs`).

use log::info;
use std::cmp::Reverse;
use std::path::PathBuf;
use tokio::time::{Duration, Instant};

use super::super::types::{SessionStats, SessionWorkspaceInfo};
use super::SessionManager;

impl SessionManager {
    /// Fast session creation using template workspace (delegated to Directory Service)
    async fn create_session_workspace_async(&self, session_id: &str) -> Result<PathBuf, String> {
        let session_dir = self
            .directory_service
            .create_session_workspace(session_id)
            .await?;

        // Add to workspace pool
        let workspace_info = SessionWorkspaceInfo {
            session_id: session_id.to_string(),
            workspace_path: session_dir.clone(),
            workspace_override: None,
            created_at: Instant::now(),
            last_accessed: Instant::now(),
            is_template: false,
        };

        {
            let mut pool = self
                .workspace_pool
                .write()
                .map_err(|e| format!("Failed to write workspace pool: {e}"))?;
            pool.insert(session_id.to_string(), workspace_info);
        }

        Ok(session_dir)
    }

    /// Get all active sessions with their workspace information
    pub fn get_active_sessions(&self) -> Result<Vec<SessionWorkspaceInfo>, String> {
        let pool = self
            .workspace_pool
            .read()
            .map_err(|e| format!("Failed to read workspace pool: {e}"))?;

        let mut sessions: Vec<SessionWorkspaceInfo> = pool.values().cloned().collect();
        sessions.sort_by_key(|session| Reverse(session.last_accessed));
        Ok(sessions)
    }

    /// Get specific session info
    pub fn get_session_info(&self, session_id: &str) -> Option<SessionWorkspaceInfo> {
        let pool = self.workspace_pool.read().ok()?;
        pool.get(session_id).cloned()
    }

    /// Pre-allocate sessions for faster switching
    pub async fn pre_allocate_sessions(&self, count: usize) -> Result<Vec<String>, String> {
        let mut allocated_sessions = Vec::new();

        for i in 0..count {
            let timestamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let session_id = format!("pool-{timestamp}-{i}");
            self.create_session_workspace_async(&session_id).await?;
            allocated_sessions.push(session_id);
        }

        info!(
            "Pre-allocated {} sessions for fast switching",
            allocated_sessions.len()
        );
        Ok(allocated_sessions)
    }

    /// Get or create a session from the pool (instant switching)
    pub async fn get_pooled_session(&self) -> Result<String, String> {
        // First check if there are any pre-allocated sessions
        let unused_session_id = {
            let pool = self
                .workspace_pool
                .read()
                .map_err(|e| format!("Failed to read workspace pool: {e}"))?;

            // Find unused pool sessions (session_id starts with "pool-")
            pool.values()
                .find(|info| info.session_id.starts_with("pool-"))
                .map(|info| info.session_id.clone())
        };

        if let Some(session_id) = unused_session_id {
            let new_session_id = crate::utils::session_id::generate_session_id();
            self.rename_session(&session_id, &new_session_id).await?;
            Ok(new_session_id)
        } else {
            let new_session_id = crate::utils::session_id::generate_session_id();
            self.create_session_workspace_async(&new_session_id).await?;
            Ok(new_session_id)
        }
    }

    /// Rename a session in the pool
    async fn rename_session(
        &self,
        old_session_id: &str,
        new_session_id: &str,
    ) -> Result<(), String> {
        // Extract session info from pool first
        let (old_path, mut session_info) = {
            let mut pool = self
                .workspace_pool
                .write()
                .map_err(|e| format!("Failed to write workspace pool: {e}"))?;

            if let Some(mut session_info) = pool.remove(old_session_id) {
                let old_path = session_info.workspace_path.clone();
                session_info.session_id = new_session_id.to_string();
                session_info.last_accessed = Instant::now();
                (old_path, session_info)
            } else {
                return Ok(()); // Session not found, nothing to rename
            }
        };

        // Perform async operation without holding lock
        let new_path = old_path
            .parent()
            .ok_or("Invalid workspace path")?
            .join(new_session_id);

        tokio::fs::rename(&old_path, &new_path)
            .await
            .map_err(|e| format!("Failed to rename workspace directory: {e}"))?;

        session_info.workspace_path = new_path;

        // Reacquire lock to insert updated session info
        {
            let mut pool = self
                .workspace_pool
                .write()
                .map_err(|e| format!("Failed to write workspace pool: {e}"))?;
            pool.insert(new_session_id.to_string(), session_info);
        }

        info!("Renamed session '{old_session_id}' to '{new_session_id}'");

        Ok(())
    }

    /// Get session statistics
    pub fn get_session_stats(&self) -> Result<SessionStats, String> {
        let pool = self
            .workspace_pool
            .read()
            .map_err(|e| format!("Failed to read workspace pool: {e}"))?;

        let now = Instant::now();
        let total_sessions = pool.len();
        let active_sessions = pool
            .values()
            .filter(|info| now.duration_since(info.last_accessed) < Duration::from_secs(3600))
            .count();

        let pool_sessions = pool
            .values()
            .filter(|info| info.session_id.starts_with("pool-"))
            .count();

        Ok(SessionStats {
            total_sessions,
            active_sessions,
            pool_sessions,
        })
    }
}
