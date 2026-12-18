use log::info;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tokio::time::{Duration, Instant};

use super::types::{SessionStats, SessionWorkspaceInfo};
use crate::repositories::session_repository::SessionRepository as _;
use crate::services::SessionDirectoryService;

#[derive(Clone, Debug)]
pub struct SessionManager {
    pub(crate) directory_service: SessionDirectoryService,
    pub(crate) workspace_pool: Arc<RwLock<HashMap<String, SessionWorkspaceInfo>>>,
}

impl SessionManager {
    pub fn new() -> Result<Self, String> {
        let profile = crate::profile::resolve_profile();
        let base_data_dir = crate::profile::data_dir(profile);
        Self::new_with_base_dir(base_data_dir)
    }

    pub fn new_with_base_dir(base_data_dir: PathBuf) -> Result<Self, String> {
        let directory_service = SessionDirectoryService::new(base_data_dir.clone())?;

        info!("SessionManager initialized with base directory: {base_data_dir:?}");

        Ok(Self {
            directory_service,
            workspace_pool: Arc::new(RwLock::new(HashMap::new())),
        })
    }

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

    /// Clean up old or unused sessions
    pub async fn cleanup_old_sessions(
        &self,
        max_age_hours: u64,
        keep_recent: usize,
    ) -> Result<usize, String> {
        let max_age = Duration::from_secs(max_age_hours * 3600);
        let now = Instant::now();
        let mut sessions_to_remove = Vec::new();

        {
            let pool = self
                .workspace_pool
                .read()
                .map_err(|e| format!("Failed to read workspace pool: {e}"))?;

            let mut sorted_sessions: Vec<_> = pool.values().collect();
            sorted_sessions.sort_by_key(|session| Reverse(session.last_accessed));

            // Keep the most recent sessions, remove older ones
            for (index, session_info) in sorted_sessions.iter().enumerate() {
                if index >= keep_recent && now.duration_since(session_info.last_accessed) > max_age
                {
                    sessions_to_remove.push(session_info.session_id.clone());
                }
            }
        }

        let mut removed_count = 0;
        for session_id in sessions_to_remove {
            if let Ok(()) = self.remove_session(&session_id).await {
                removed_count += 1;
            }
        }

        info!("Cleaned up {removed_count} old sessions");
        Ok(removed_count)
    }

    /// Remove a specific session. Idempotent for sessions absent from the
    /// pool (#2942 G3.3(d)): after an app restart the session is not in the
    /// pool, yet deletion must still remove the default workspace directory
    /// (which holds the session plugin store, #2942 D1 revised).
    pub async fn remove_session(&self, session_id: &str) -> Result<(), String> {
        // #3636: hand the default directory to surviving sessions that still
        // share it before it is removed. Cascade descendants are excluded —
        // the same delete removes them too. The delete-only path transfers
        // with `&[]` first, where children survive.
        let descendants = if crate::state::try_get_session_repository().is_some() {
            crate::services::SessionCleanupService::collect_descendant_ids(session_id)
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        self.transfer_shared_workspace(session_id, &descendants)
            .await;

        // Remove session from pool if present; absence is not an error —
        // the default directory removal below is deterministic anyway.
        let workspace_info = {
            let mut pool = self
                .workspace_pool
                .write()
                .map_err(|e| format!("Failed to write workspace pool: {e}"))?;

            pool.remove(session_id)
        };

        if let Some(info) = &workspace_info {
            // Safety: Never delete workspace overrides (user-provided custom directories)
            if let Some(workspace_override) = &info.workspace_override {
                info!(
                    "Session '{}' has a workspace override. Preserving custom directory: {:?}",
                    session_id, workspace_override
                );
            }
        }

        // Always remove the default isolated workspace directory
        // (it's safe to call even if the directory was never created)
        self.directory_service.remove_workspace(session_id).await?;

        info!(
            "Removed session '{}' (internal workspace cleaned)",
            session_id
        );
        Ok(())
    }

    /// #3636: hand the default workspace directory of `session_id` to the
    /// sessions that still use it (forks created with a shared workspace)
    /// before [`remove_session`](Self::remove_session) deletes it.
    ///
    /// `excluded_ids` are sessions this delete removes as well (cascade
    /// descendants); they are not survivors. Failures are logged, not
    /// returned: the delete must not fail because of a transfer problem.
    pub async fn transfer_shared_workspace(&self, session_id: &str, excluded_ids: &[String]) {
        let default_dir = self
            .directory_service
            .get_workspace_dir_unverified(session_id);
        if let Err(error) = self
            .transfer_shared_workspace_into(session_id, &default_dir, excluded_ids)
            .await
        {
            log::warn!(
                "Failed to transfer the shared workspace of session '{session_id}': {error}"
            );
        }
    }

    async fn transfer_shared_workspace_into(
        &self,
        session_id: &str,
        default_dir: &Path,
        excluded_ids: &[String],
    ) -> Result<(), String> {
        // Survivors: sessions whose stored workspace override points at the
        // directory about to be removed, minus this delete's own targets.
        // Without an initialized database there is no session table to ask,
        // so nothing can be a survivor (unit-test and early-startup paths).
        let Some(session_repo) = crate::state::try_get_session_repository() else {
            return Ok(());
        };
        let dir_string = default_dir.to_string_lossy().to_string();
        let mut survivors: Vec<_> = session_repo
            .get_all_sessions()
            .await
            .map_err(|e| format!("Failed to list sessions: {e}"))?
            .into_iter()
            .filter(|session| session.id != session_id && !excluded_ids.contains(&session.id))
            .filter(|session| {
                session
                    .workspace_override
                    .as_deref()
                    .is_some_and(|stored| stored == dir_string)
            })
            .collect();
        if survivors.is_empty() {
            return Ok(());
        }
        // Deterministic order: the oldest survivor takes over the directory.
        survivors.sort_by_key(|session| session.updated_at);

        // The first survivor takes over the directory contents; every other
        // survivor is re-pointed at the new owner's default directory.
        let new_owner = survivors.remove(0);
        let new_owner_dir = self
            .directory_service
            .get_workspace_dir_unverified(&new_owner.id);
        let source_dir = default_dir.to_path_buf();
        let destination_dir = new_owner_dir.clone();
        tokio::task::spawn_blocking(move || move_dir_contents(&source_dir, &destination_dir))
            .await
            .map_err(|e| format!("Failed to move the shared workspace contents: {e}"))??;

        let new_owner_dir_string = new_owner_dir.to_string_lossy().to_string();
        let mut re_pointed: Vec<(String, Option<String>)> = vec![(new_owner.id.clone(), None)];
        for survivor in &survivors {
            re_pointed.push((survivor.id.clone(), Some(new_owner_dir_string.clone())));
        }

        for (changed_id, new_override) in &re_pointed {
            let mut metadata = session_repo
                .get_session(changed_id)
                .await
                .map_err(|e| format!("Failed to load session {changed_id}: {e}"))?
                .ok_or_else(|| format!("Session {changed_id} disappeared during the transfer"))?;
            metadata.workspace_override = new_override.clone();
            // A Docker fork mounts the shared host path; follow the move into
            // the new owner's directory. The new owner's own override is
            // cleared, but its host path must still name the directory it took
            // over: leaving it `None` makes `docker_host_workspace_path()` fail
            // with MissingHostWorkspacePath (session_config.rs:19-25). Every
            // changed survivor resolves to this same value, which is also what
            // the re-pointed survivors are given.
            if metadata
                .docker_host_workspace_path
                .as_deref()
                .is_some_and(|stored| stored == dir_string)
            {
                metadata.docker_host_workspace_path = Some(new_owner_dir_string.clone());
            }
            session_repo
                .upsert_session(&metadata)
                .await
                .map_err(|e| format!("Failed to persist the new workspace of {changed_id}: {e}"))?;
            let pool_result = match new_override {
                Some(path) => {
                    self.set_workspace_override(changed_id, PathBuf::from(path))
                        .await
                }
                None => self.remove_workspace_override(changed_id).await,
            };
            if let Err(error) = pool_result {
                log::warn!(
                    "Failed to update the workspace pool for session '{changed_id}': {error}"
                );
            }
        }

        info!(
            "Transferred the shared workspace of session '{session_id}' to session '{}' ({} more survivor(s) re-pointed)",
            new_owner.id,
            re_pointed.len() - 1
        );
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

/// Move every entry of `source` into `destination`, renaming colliding
/// entries with a numeric suffix so the destination keeps its own files
/// (for example the surviving session's `.libragent` data, #3636). The
/// emptied `source` directory itself is removed.
fn move_dir_contents(source: &Path, destination: &Path) -> Result<(), String> {
    if !source.exists() {
        return Ok(());
    }
    fs::create_dir_all(destination)
        .map_err(|error| format!("Failed to create {}: {error}", destination.display()))?;
    let entries = fs::read_dir(source)
        .map_err(|error| format!("Failed to read {}: {error}", source.display()))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| format!("Failed to read an entry of {}: {error}", source.display()))?;
        let file_name = entry.file_name().to_string_lossy().to_string();
        let mut target = destination.join(&file_name);
        if target.exists() {
            // The destination already owns this name: park the incoming
            // entry under a suffixed name instead of overwriting.
            let mut suffix = 1;
            loop {
                target = destination.join(format!("{file_name}-{suffix}"));
                if !target.exists() {
                    break;
                }
                suffix += 1;
            }
        }
        fs::rename(entry.path(), &target).map_err(|error| {
            format!(
                "Failed to move {} to {}: {error}",
                entry.path().display(),
                target.display()
            )
        })?;
    }
    let _ = fs::remove_dir(source);
    Ok(())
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

    #[tokio::test]
    async fn remove_session_removes_default_dir_even_when_not_in_pool() {
        // #2942 G3.3(d): after an app restart the session is not in the
        // pool, yet delete must still remove the default workspace directory
        // — and with it the session plugin store inside it.
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().join("data");
        let manager = SessionManager::new_with_base_dir(base.clone()).unwrap();
        let sid = "ghost-session";
        let default_dir = base.join("workspaces").join(sid);
        let store = default_dir.join(".libragent").join("plugins");
        std::fs::create_dir_all(&store).unwrap();

        assert!(manager.workspace_pool.read().unwrap().get(sid).is_none());
        manager.remove_session(sid).await.unwrap();

        assert!(
            !default_dir.exists(),
            "not-in-pool delete must still remove the default directory"
        );
    }

    /// #3636: `move_dir_contents` moves every entry and parks colliding
    /// incoming entries under a suffixed name, so the destination keeps its
    /// own files (the surviving session's `.libragent` data).
    #[test]
    fn move_dir_contents_parks_collisions() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        std::fs::create_dir_all(source.join(".libragent")).unwrap();
        std::fs::write(source.join("note.txt"), "shared").unwrap();
        std::fs::write(source.join(".libragent").join("theirs"), "t").unwrap();
        std::fs::create_dir_all(destination.join(".libragent")).unwrap();
        std::fs::write(destination.join(".libragent").join("mine"), "m").unwrap();

        super::move_dir_contents(&source, &destination).unwrap();

        assert_eq!(
            std::fs::read_to_string(destination.join("note.txt")).unwrap(),
            "shared"
        );
        assert_eq!(
            std::fs::read_to_string(destination.join(".libragent").join("mine")).unwrap(),
            "m"
        );
        assert!(
            destination.join(".libragent-1").join("theirs").exists(),
            "the colliding incoming entry must be parked, not overwritten"
        );
        assert!(
            !source.exists(),
            "the emptied source directory must be removed"
        );
    }

    /// #3636: deleting a session hands its default workspace directory to a
    /// surviving fork: the contents move into the fork's default directory,
    /// the fork's override is cleared, and cascade descendants removed by the
    /// same delete are not counted as survivors.
    ///
    /// #3646 G1.1: both survivors are Docker sessions mounting the shared
    /// directory, so the transfer must re-point their `docker_host_workspace_path`
    /// at the new owner's directory — including the new owner, whose own
    /// override is cleared and would otherwise lose its host path.
    #[tokio::test]
    async fn transfer_shared_workspace_hands_the_directory_to_survivors() {
        use crate::repositories::{SessionMetadata, SqliteSessionRepository};

        let env = crate::agent::lifecycle::creation::test_support::init_isolated_test_env().await;
        let connection = env.db.as_ref().clone();
        crate::state::set_database_connection(connection.clone());
        crate::state::set_session_repository(SqliteSessionRepository::new(connection));
        let session_repo = crate::state::get_session_repository();

        let temp = tempfile::tempdir().unwrap();
        let manager = SessionManager::new_with_base_dir(temp.path().to_path_buf()).unwrap();

        let source_dir = manager.get_session_default_workspace_dir_unverified("src-transfer");
        std::fs::create_dir_all(source_dir.join(".libragent")).unwrap();
        std::fs::write(source_dir.join("note.txt"), "shared").unwrap();

        let source = SessionMetadata::test_fixture("src-transfer");
        session_repo.upsert_session(&source).await.unwrap();

        // A surviving fork shares the source's default directory and mounts it
        // as its Docker host path. The oldest survivor takes the directory over.
        let mut fork = SessionMetadata::test_fixture("fork-transfer");
        fork.workspace_override = Some(source_dir.to_string_lossy().to_string());
        fork.docker_host_workspace_path = Some(source_dir.to_string_lossy().to_string());
        fork.updated_at = 1000;
        session_repo.upsert_session(&fork).await.unwrap();
        let fork_dir = manager.get_session_default_workspace_dir_unverified("fork-transfer");
        std::fs::create_dir_all(fork_dir.join(".libragent")).unwrap();
        std::fs::write(fork_dir.join(".libragent").join("mine"), "m").unwrap();

        // A younger Docker survivor is re-pointed at the new owner's directory
        // instead of taking it over.
        let mut peer = SessionMetadata::test_fixture("peer-transfer");
        peer.workspace_override = Some(source_dir.to_string_lossy().to_string());
        peer.docker_host_workspace_path = Some(source_dir.to_string_lossy().to_string());
        peer.updated_at = 2000;
        session_repo.upsert_session(&peer).await.unwrap();

        // A cascade descendant that shares the directory is removed too.
        let mut descendant = SessionMetadata::test_fixture("desc-transfer");
        descendant.workspace_override = Some(source_dir.to_string_lossy().to_string());
        session_repo.upsert_session(&descendant).await.unwrap();

        manager
            .transfer_shared_workspace("src-transfer", &["desc-transfer".to_string()])
            .await;

        // The survivor took over the directory contents; its own data lives.
        assert_eq!(
            std::fs::read_to_string(fork_dir.join("note.txt")).unwrap(),
            "shared"
        );
        assert_eq!(
            std::fs::read_to_string(fork_dir.join(".libragent").join("mine")).unwrap(),
            "m"
        );
        assert!(fork_dir.join(".libragent-1").exists());
        assert!(!source_dir.exists(), "the shared directory moved away");

        // The survivor's override is cleared; it now uses its own directory.
        let updated_fork = session_repo
            .get_session("fork-transfer")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(updated_fork.workspace_override, None);

        // G1.1: the new owner keeps a host path naming the directory it took
        // over. `None` here fails `docker_host_workspace_path()` with
        // MissingHostWorkspacePath on the next Docker command.
        let fork_dir_string = fork_dir.to_string_lossy().to_string();
        assert_eq!(
            updated_fork.docker_host_workspace_path.as_deref(),
            Some(fork_dir_string.as_str()),
            "the new owner must keep a host path"
        );

        // The younger survivor is re-pointed at the new owner's directory,
        // host path included.
        let updated_peer = session_repo
            .get_session("peer-transfer")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            updated_peer.workspace_override.as_deref(),
            Some(fork_dir_string.as_str())
        );
        assert_eq!(
            updated_peer.docker_host_workspace_path.as_deref(),
            Some(fork_dir_string.as_str())
        );

        // The excluded cascade descendant is untouched.
        let updated_descendant = session_repo
            .get_session("desc-transfer")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            updated_descendant.workspace_override.as_deref(),
            Some(source_dir.to_string_lossy().to_string().as_str())
        );
    }
}
