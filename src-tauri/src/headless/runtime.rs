//! Ephemeral runtime, database, and cleanup lifecycle (#2887).
//!
//! The per-process `TempDir`, the read-only SQLite snapshot, the fork base, and
//! the run write-back.

use crate::agent::context::registry::ContextRegistry;
use crate::agent::session_manager::execution_mode::set_execution_mode_in;
use crate::agent::state::AgentSession;
use crate::headless::cli::HeadlessArgs;
use crate::headless::ephemeral_db::{
    resolve_headless_config, resolve_workspace_path, EphemeralEnvironment, ResolvedHeadlessConfig,
};
use crate::headless::output::{write_final_output, HeadlessResultPayload};
use crate::headless::runner::{monitor_headless_session, HeadlessMonitorParams, InterruptSignal};
use crate::headless::writeback;
use crate::models::chat::{Message, MessageSource};
use crate::models::workspace_isolation::{DockerWorkspaceConfig, WorkspaceIsolationMode};
use crate::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteAssistantRepository,
    SqliteSessionRepository, SqliteSettingsRepository,
};
use crate::services::WorkspaceRuntimeManager;
use sea_orm::DatabaseConnection;
use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::{watch, RwLock};

/// Connect and migrate the ephemeral SQLite database inside `EphemeralEnvironment`.
pub async fn init_ephemeral_database(db_path: &Path) -> Result<DatabaseConnection, String> {
    let db_url = crate::utils::sqlite::format_sqlite_url(db_path.to_string_lossy().as_ref());
    crate::lifecycle::database::init_database(&db_url)
        .await
        .map_err(|e| format!("Failed to initialize ephemeral database: {e}"))
}

/// Point-in-time marker of the persisted history a run started from (#2859).
///
/// S8 (#2860) uses it as the merge-or-fork base when a `--session` run is
/// written back to the profile DB. A fresh-session run captures an empty base.
/// #2878: the base is the session's `version` counter, which every message
/// insert, update (including upsert-on-conflict), and delete bumps — so an
/// in-place edit of an existing message cannot hide behind an unchanged
/// message count and newest id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionForkBase {
    pub session_id: String,
    pub version: i64,
}

/// Read the session's persisted message-change counter from the snapshot, so
/// the fork base is identical whether the session was continued or just
/// created.
async fn capture_fork_base(
    db: &DatabaseConnection,
    session_id: &str,
) -> Result<SessionForkBase, String> {
    use crate::entity::session;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

    let version: Option<i64> = session::Entity::find()
        .filter(session::Column::Id.eq(session_id))
        .select_only()
        .column(session::Column::Version)
        .into_tuple()
        .one(db)
        .await
        .map_err(|e| format!("Failed to read version of session {session_id}: {e}"))?;
    // A resumed run's session row always exists in the snapshot; a missing
    // row means the snapshot is broken and must not look like version 0.
    let version = version
        .ok_or_else(|| format!("Cannot capture fork base: session {session_id} is missing"))?;
    Ok(SessionForkBase {
        session_id: session_id.to_string(),
        version,
    })
}

/// Write a finished headless run's history back into the profile database
/// (#2860): merge into the original `--session` when it is unchanged and not
/// open elsewhere, fork it otherwise, and insert a fresh run's rows as one
/// new session. See [`writeback`] for the full rules.
pub fn write_back_run(
    runtime: &EphemeralHeadlessRuntime,
) -> Result<writeback::WriteBackOutcome, String> {
    writeback::write_back_run(runtime)
}

/// Self-contained ephemeral runtime context for a single headless run.
///
/// Holds the isolated `TempDir` (`EphemeralEnvironment`), SeaORM connection to
/// the ephemeral SQLite copy, `SqliteSessionRepository`, and active session map.
/// Dropping this struct removes the `TempDir` and all temporary files.
pub struct EphemeralHeadlessRuntime {
    pub env: EphemeralEnvironment,
    pub db: DatabaseConnection,
    pub session_repo: Arc<dyn SessionRepository>,
    pub settings_repo: SqliteSettingsRepository,
    pub assistant_repo: SqliteAssistantRepository,
    pub active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    pub resolved: ResolvedHeadlessConfig,
    pub session_id: String,
    /// Persisted history the run started from, for the S8 write-back seam.
    pub fork_base: SessionForkBase,
    /// True when `--session <id>` continued an existing persisted session.
    pub resumed: bool,
}

impl EphemeralHeadlessRuntime {
    /// Bootstrap an isolated ephemeral runtime from `source_db_path` and `HeadlessArgs`.
    ///
    /// With `args.session`, the run continues that persisted session (#2859):
    /// the snapshot kept its rows, an unknown id fails clearly, and the
    /// session's own model/provider/assistant/workspace win over profile
    /// defaults (CLI flags still override). Otherwise a fresh
    /// `headless-<uuid>` session is created as before.
    pub async fn bootstrap(
        source_db_path: Option<&Path>,
        args: &HeadlessArgs,
    ) -> Result<Self, String> {
        let env = EphemeralEnvironment::create(source_db_path, args.session.as_deref())?;
        let db = init_ephemeral_database(&env.db_path).await?;

        let settings_repo = SqliteSettingsRepository::new(db.clone());
        let assistant_repo = SqliteAssistantRepository::new(db.clone());
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(db.clone()));

        let mut resolved = resolve_headless_config(args, &settings_repo, &assistant_repo).await?;
        let existing_session = match args.session.as_deref() {
            Some(id) => Some(
                session_repo
                    .get_session(id)
                    .await
                    .map_err(|e| format!("Failed to load session {id}: {e}"))?
                    .ok_or_else(|| format!("Session not found: {id}"))?,
            ),
            None => None,
        };
        if let Some(existing) = existing_session.as_ref() {
            Self::merge_resolved_with_session(args, &mut resolved, existing)?;
        }

        let resumed = existing_session.is_some();
        let session_id = match existing_session.as_ref() {
            Some(existing) => existing.id.clone(),
            None => format!("headless-{}", uuid::Uuid::new_v4()),
        };
        let now = chrono::Utc::now().timestamp_millis();
        let workspace_str = resolved.workspace_path.to_string_lossy().to_string();

        let metadata = match existing_session.as_ref() {
            Some(existing) => {
                // #3769 (item 2): without an explicit `--isolation`, the
                // continued session keeps its stored isolation; the flag
                // wins when it is given. Item 3: a Docker session whose
                // stored config is missing (created by an older CLI) gets
                // the default managed config so its container can start.
                let isolation = if args.isolation_given {
                    args.isolation
                } else {
                    existing.workspace_isolation
                };
                let docker_config = match (isolation, existing.docker_config.clone()) {
                    (WorkspaceIsolationMode::Docker, None) => {
                        Some(DockerWorkspaceConfig::default().with_default_image())
                    }
                    (_, stored) => stored,
                };
                SessionMetadata {
                    status: SessionStatus::Idle,
                    status_reason: None,
                    model: resolved.model.clone(),
                    provider: resolved.provider.clone(),
                    assistant_id: resolved.assistant_id.clone(),
                    execution_mode: resolved.execution_mode,
                    workspace_override: Some(workspace_str),
                    workspace_isolation: isolation,
                    docker_config,
                    updated_at: now,
                    ..(*existing).clone()
                }
            }
            None => SessionMetadata {
                id: session_id.clone(),
                name: None,
                status: SessionStatus::Idle,
                model: resolved.model.clone(),
                provider: resolved.provider.clone(),
                assistant_id: resolved.assistant_id.clone(),
                parent_session_id: None,
                lineage_id: Some(session_id.clone()),
                depth: Some(0),
                max_depth: None,
                max_fanout: None,
                org_id: None,
                org_name: None,
                org_root_session_id: None,
                created_at: now,
                updated_at: now,
                last_viewed_at: None,
                last_message_at: None,
                last_attention_at: None,
                last_attention_reason: None,
                is_bookmarked: false,
                execution_mode: resolved.execution_mode,
                workspace_override: Some(workspace_str),
                workspace_isolation: args.isolation,
                // #3769 (item 1): a new Docker session stores the default
                // managed config; `None` would fail with `MissingDockerConfig`
                // when the runtime manager creates the container.
                docker_config: (args.isolation == WorkspaceIsolationMode::Docker)
                    .then(|| DockerWorkspaceConfig::default().with_default_image()),
                docker_container_name: None,
                docker_host_workspace_path: None,
                status_reason: None,
                forked_from: None,
                tool_config_override: None,
            },
        };

        session_repo
            .upsert_session(&metadata)
            .await
            .map_err(|e| format!("Failed to create ephemeral session record: {e}"))?;

        let fork_base = capture_fork_base(&db, &session_id).await?;

        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        let session = AgentSession::new(metadata, Arc::new(ContextRegistry::new()), None);
        active_sessions
            .write()
            .await
            .insert(session_id.clone(), session);

        let _ = set_execution_mode_in(
            &active_sessions,
            &session_repo,
            None,
            &session_id,
            resolved.execution_mode,
        )
        .await;

        Ok(Self {
            env,
            db,
            session_repo,
            settings_repo,
            assistant_repo,
            active_sessions,
            resolved,
            session_id,
            fork_base,
            resumed,
        })
    }

    /// A continued session keeps its own model, provider, assistant, and
    /// workspace; CLI flags still win, and profile defaults never replace the
    /// session's own configuration (#2859).
    pub(super) fn merge_resolved_with_session(
        args: &HeadlessArgs,
        resolved: &mut ResolvedHeadlessConfig,
        existing: &SessionMetadata,
    ) -> Result<(), String> {
        if args.model.is_none() {
            resolved.model = existing.model.clone();
        }
        if args.provider.is_none() {
            resolved.provider = existing.provider.clone();
        }
        if args.assistant.is_none() && existing.assistant_id.is_some() {
            resolved.assistant_id = existing.assistant_id.clone();
        }
        if let Some(stored) = existing.workspace_override.as_deref() {
            resolved.workspace_path = resolve_workspace_path(Some(Path::new(stored)))
                .map_err(|e| format!("Workspace of session {} is unavailable: {e}", existing.id))?;
        }
        Ok(())
    }

    /// Run a headless turn using a custom async turn driver and monitor it to completion.
    pub async fn run_with_driver<F, Fut, Out, ErrOut>(
        self,
        args: &HeadlessArgs,
        interrupt_rx: watch::Receiver<Option<InterruptSignal>>,
        driver: F,
        stdout: &mut Out,
        stderr: &mut ErrOut,
    ) -> HeadlessResultPayload
    where
        F: FnOnce(
                String,
                Arc<dyn SessionRepository>,
                Arc<RwLock<HashMap<String, AgentSession>>>,
                ResolvedHeadlessConfig,
            ) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
        Out: Write,
        ErrOut: Write,
    {
        let workspace_str = self.resolved.workspace_path.to_string_lossy().to_string();
        let execution_mode = self.resolved.execution_mode;

        let user_msg = Message::new_user_message(
            self.session_id.clone(),
            args.prompt.clone(),
            Some(MessageSource::Ui),
            self.resolved.assistant_id.clone(),
        );
        {
            let active = self.active_sessions.read().await;
            if let Some(session) = active.get(&self.session_id) {
                session.messages.write().await.push(user_msg);
            }
        }

        let driver_session_id = self.session_id.clone();
        let driver_repo = self.session_repo.clone();
        let driver_active = self.active_sessions.clone();
        let driver_resolved = self.resolved.clone();

        let driver_handle = tokio::spawn(async move {
            if let Err(err) = driver(
                driver_session_id.clone(),
                driver_repo.clone(),
                driver_active.clone(),
                driver_resolved,
            )
            .await
            {
                let _ = driver_repo
                    .update_status(&driver_session_id, SessionStatus::Error, Some(&err))
                    .await;
                let mut active = driver_active.write().await;
                if let Some(session) = active.get_mut(&driver_session_id) {
                    session.metadata.status = SessionStatus::Error;
                    session.metadata.status_reason = Some(err);
                }
            }
        });

        let monitor_params = HeadlessMonitorParams {
            session_repo: &self.session_repo,
            active_sessions: &self.active_sessions,
            session_id: &self.session_id,
            workspace_path: workspace_str,
            execution_mode,
            model: self.resolved.model.clone(),
            provider: self.resolved.provider.clone(),
            assistant_id: self.resolved.assistant_id.clone(),
            output_format: args.output_format,
            timeout: args.timeout_secs.map(Duration::from_secs),
            poll_interval: Duration::from_millis(15),
        };

        let mut payload = monitor_headless_session(monitor_params, interrupt_rx, stdout).await;

        driver_handle.abort();
        // Reap the aborted driver task before teardown: an unreaped task can
        // still hold a pooled SQLite connection, and Windows (unlike Linux)
        // refuses to delete a file while a handle to it is open.
        let _ = driver_handle.await;

        // S8 (#2860): the run's rows are still present here, so the
        // write-back must happen before cleanup removes them. It covers
        // every terminal status: the monitor returned, so the run is over.
        let write_back = match write_back_run(&self) {
            Ok(outcome) => Some(outcome),
            Err(err) => {
                eprintln!("warning: headless write-back failed: {err}");
                None
            }
        };

        cleanup_headless_run(
            &self.session_id,
            &self.session_repo,
            &self.active_sessions,
            &self.db,
            &self.env.temp_dir,
            self.env.profile_db_path.as_deref(),
        )
        .await;

        // Report the profile-database session this run ended as, before the
        // final result line is emitted (#2860).
        if let Some(outcome) = write_back {
            payload.session_id = outcome.session_id;
            payload.forked_from = outcome.forked_from;
        }

        let _ = write_final_output(args.output_format, &payload, stdout, stderr);
        payload
    }
}

/// Describe a failed ephemeral-dir removal, naming the surviving entries so
/// the log identifies the handle holder (#2919 requirement 3): SQLite shows
/// up as `*.db`, `*.db-wal`, `*.db-shm`; the WebView as `webview-cache` /
/// `EBWebView`.
fn removal_failure_message(path: &Path, err: &std::io::Error) -> String {
    let survivors = surviving_entries(path);
    // The SQLite hint only helps when a database file actually survived
    // (gatekeeper S1.2); a WebView-only leftover gets no misleading advice.
    let hint = if survivors.iter().any(|name| name.contains(".db")) {
        " (SQLite handles show up as *.db/*.db-wal/*.db-shm, the WebView as webview-cache)"
    } else {
        ""
    };
    format!(
        "warning: failed to remove ephemeral headless directory {path:?}: {err}; \
         surviving entries: {survivors:?}{hint}"
    )
}

/// Entries still under `path` (up to two levels deep, so a database in a
/// subdirectory is named as `<subdir>/<name>.db-wal` itself) after a failed
/// removal (empty if the directory is gone or unreadable).
fn surviving_entries(path: &Path) -> Vec<String> {
    walkdir::WalkDir::new(path)
        .min_depth(1)
        .max_depth(2)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            entry
                .path()
                .strip_prefix(path)
                .ok()
                .map(|rel| rel.to_string_lossy().into_owned())
        })
        .collect()
}

const REMOVAL_RETRY_ATTEMPTS: u32 = 40;
const REMOVAL_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// Remove `path` recursively, yielding to the async runtime between attempts.
///
/// The SQLite pool close in `cleanup_headless_run`
/// only marks the pool closed; each connection's driver task drops the file
/// handle when it next gets polled. A blocking `std::thread::sleep` on the
/// runtime thread (which is what the old retry did) starves exactly those
/// tasks, so every attempt raced the still-open handle and the ephemeral
/// directory survived the whole window on Windows (#2919). An async sleep
/// lets the releasing tasks run, so the directory becomes removable within
/// the first few attempts.
pub(super) async fn remove_temp_dir_with_retry_async(path: &Path) {
    for attempt in 0..REMOVAL_RETRY_ATTEMPTS {
        match std::fs::remove_dir_all(path) {
            Ok(()) => break,
            Err(ref e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) if attempt + 1 < REMOVAL_RETRY_ATTEMPTS => {
                tokio::time::sleep(REMOVAL_RETRY_INTERVAL).await;
            }
            Err(err) => {
                eprintln!("{}", removal_failure_message(path, &err));
            }
        }
    }
}

/// Shared teardown for every headless run path (production binary and tests):
/// remove an unowned run container, drop the active session entry, delete the
/// ephemeral session record, close the database connection, and remove the
/// ephemeral `TempDir`.
pub async fn cleanup_headless_run(
    session_id: &str,
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    db: &DatabaseConnection,
    temp_dir: &TempDir,
    profile_db_path: Option<&Path>,
) {
    // #3769 (item 5): the run's managed container is removed only when no
    // persisted session owns it. The ephemeral metadata must be read before
    // the row is deleted below.
    remove_unowned_run_container(session_repo, profile_db_path, session_id).await;

    // Dropping the in-memory entry cannot fail. The other two can, and a failed
    // delete leaves an orphan session row, so say so on stderr.
    active_sessions.write().await.remove(session_id);
    if let Err(err) = session_repo.delete_session(session_id).await {
        eprintln!("warning: failed to delete ephemeral session {session_id}: {err}");
    }
    if let Err(err) = db.clone().close().await {
        eprintln!("warning: failed to close ephemeral database: {err}");
    }
    // Remove the temp dir explicitly instead of relying on the implicit
    // `TempDir` drop so the retry above runs while the caller can still
    // report the outcome; the later `TempDir::drop` sees `NotFound` and
    // treats it as success. The async retry yields between attempts so the
    // SQLite driver tasks can actually finish releasing their handles
    // (#2919).
    remove_temp_dir_with_retry_async(temp_dir.path()).await;
}

/// #3769 (item 5): ownership of a run's session id by the profile database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProfileOwnership {
    /// The profile database has a row for the run's session id.
    RowPresent,
    /// There is no profile database, or one without such a row.
    RowAbsent,
    /// The profile database could not be read; ownership is unknown.
    Unreadable,
}

/// Whether a run's managed container must be removed: only a Docker run whose
/// session row is absent from the profile database owns no container. A fresh
/// or merged run keeps its container for later `--session <id>` reuse; a fork
/// keeps the source container, which belongs to the original session. An
/// unreadable profile database keeps the container (conservative).
pub(super) fn should_remove_run_container(
    isolation: WorkspaceIsolationMode,
    ownership: ProfileOwnership,
) -> bool {
    isolation == WorkspaceIsolationMode::Docker && ownership == ProfileOwnership::RowAbsent
}

/// Read the run's session metadata and remove its managed container when no
/// profile session row owns it. Removal errors go to stderr; the exit code is
/// unchanged.
pub(super) async fn remove_unowned_run_container(
    session_repo: &Arc<dyn SessionRepository>,
    profile_db_path: Option<&Path>,
    session_id: &str,
) {
    let metadata = match session_repo.get_session(session_id).await {
        Ok(Some(metadata)) => metadata,
        Ok(None) => return,
        Err(err) => {
            eprintln!(
                "warning: headless container cleanup skipped: cannot read session {session_id}: {err}"
            );
            return;
        }
    };
    if metadata.workspace_isolation != WorkspaceIsolationMode::Docker {
        return;
    }
    let ownership = writeback::profile_session_row_ownership(profile_db_path, session_id);
    if !should_remove_run_container(metadata.workspace_isolation, ownership) {
        return;
    }
    if let Err(err) = WorkspaceRuntimeManager::remove_runtime_for_session(&metadata).await {
        eprintln!(
            "warning: failed to remove the container of unowned headless session {session_id}: {err}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surviving_entries_names_the_files_and_the_failure_message_carries_them() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("sessions.db-wal"), b"held").unwrap();
        std::fs::create_dir_all(dir.path().join("webview-cache")).unwrap();
        // A database below a subdirectory must be named itself, not just the
        // directory (gatekeeper S1.1).
        std::fs::create_dir_all(dir.path().join("nested")).unwrap();
        std::fs::write(dir.path().join("nested").join("headless.db"), b"held").unwrap();

        let mut entries = surviving_entries(dir.path());
        entries.sort();
        let separator = std::path::MAIN_SEPARATOR;
        assert_eq!(
            entries,
            vec![
                "nested".to_string(),
                format!("nested{separator}headless.db"),
                "sessions.db-wal".to_string(),
                "webview-cache".to_string(),
            ]
        );

        let err = std::io::Error::from(std::io::ErrorKind::Other);
        let message = removal_failure_message(dir.path(), &err);
        assert!(
            message.contains("sessions.db-wal"),
            "message names the holder: {message}"
        );
        assert!(
            message.contains("webview-cache"),
            "message names the holder: {message}"
        );
        assert!(
            message.contains("headless.db"),
            "message names nested holders: {message}"
        );
        assert!(
            message.contains("SQLite handles"),
            "db survivors carry the SQLite hint: {message}"
        );

        let missing = dir.path().join("nope");
        assert!(surviving_entries(&missing).is_empty());
    }

    #[test]
    fn removal_failure_message_skips_sqlite_hint_without_db_survivors() {
        // Gatekeeper S1.2: a WebView-only leftover must not get SQLite advice.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("EBWebView")).unwrap();

        let err = std::io::Error::from(std::io::ErrorKind::Other);
        let message = removal_failure_message(dir.path(), &err);
        assert!(message.contains("EBWebView"), "names the holder: {message}");
        assert!(
            !message.contains("SQLite handles"),
            "no misleading SQLite hint: {message}"
        );
    }

    /// Gatekeeper G1.2: regression through the real `cleanup_headless_run`
    /// with a real SeaORM SQLite pool in the temp dir, on a current-thread
    /// runtime — the same shape as the production teardown. `db.close()`
    /// only marks the pool closed; the connections' driver tasks drop the
    /// file handles when the runtime next polls them. A blocking sleep in
    /// the retry starved exactly those tasks on Windows, where deletion
    /// fails while any handle is open, and the directory survived the whole
    /// 2 s window (#2919). Windows-only because Linux unlinks open files
    /// silently, so the assertion is only meaningful where the flake lived.
    #[cfg(windows)]
    #[tokio::test]
    async fn cleanup_headless_run_removes_temp_dir_with_real_sqlite_pool() {
        use sea_orm::EntityTrait;

        let temp_dir = TempDir::new().unwrap();
        let db = init_ephemeral_database(&temp_dir.path().join("headless.db"))
            .await
            .unwrap();
        // Force a real query so the pool has an established connection whose
        // driver task holds the database file handles.
        let _ = crate::entity::session::Entity::find()
            .one(&db)
            .await
            .unwrap();

        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(db.clone()));
        let active_sessions: Arc<RwLock<HashMap<String, AgentSession>>> =
            Arc::new(RwLock::new(HashMap::new()));

        cleanup_headless_run(
            "cleanup-sqlite-pool-test",
            &session_repo,
            &active_sessions,
            &db,
            &temp_dir,
            None,
        )
        .await;

        assert!(
            !temp_dir.path().exists(),
            "temp dir must be gone after cleanup; survivors: {:?}",
            surviving_entries(temp_dir.path())
        );
    }

    /// Regression test for #2919: the retry must yield to the runtime between
    /// attempts. A concurrent task removes the blocking file 150 ms in; the
    /// old blocking `std::thread::sleep` retry starved that task on a
    /// current-thread runtime and the directory survived the whole window.
    #[tokio::test]
    async fn async_retry_yields_so_a_concurrent_releaser_can_finish() {
        let dir = tempfile::tempdir().unwrap();
        let dir_path = dir.path().to_path_buf();
        let blocker = dir_path.join("sessions.db-wal");
        std::fs::write(&blocker, b"held").unwrap();

        let blocker_for_task = blocker.clone();
        let releaser = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let _ = std::fs::remove_file(&blocker_for_task);
        });

        remove_temp_dir_with_retry_async(&dir_path).await;
        releaser.await.unwrap();

        assert!(
            !dir_path.exists(),
            "async retry must yield so the concurrent releaser can run (#2919)"
        );
    }

    // ── #3769: Docker isolation metadata and container ownership ──────────

    use crate::execution_mode::ExecutionMode;
    use crate::headless::cli::{parse_cli, CliCommand, TtyState};
    use crate::models::workspace_isolation::DEFAULT_SESSION_IMAGE;

    fn headless_args(argv: &[&str]) -> HeadlessArgs {
        let tty = TtyState {
            stdin_is_tty: true,
            stdout_is_tty: true,
        };
        let args: Vec<String> = argv.iter().map(|s| (*s).to_string()).collect();
        match parse_cli(&args, tty, None).expect("parse headless args") {
            CliCommand::Headless(args) => args,
            other => panic!("expected Headless, got {other:?}"),
        }
    }

    /// Seed one session row into a profile database.
    async fn seed_profile_session(
        profile: &Path,
        id: &str,
        workspace: &Path,
        isolation: WorkspaceIsolationMode,
        docker_config: Option<DockerWorkspaceConfig>,
    ) {
        let db = init_ephemeral_database(profile).await.unwrap();
        let repo = SqliteSessionRepository::new(db.clone());
        let now = chrono::Utc::now().timestamp_millis();
        repo.upsert_session(&SessionMetadata {
            id: id.to_string(),
            name: None,
            status: SessionStatus::Idle,
            status_reason: None,
            model: "gpt-4o".to_string(),
            provider: "openai".to_string(),
            assistant_id: None,
            parent_session_id: None,
            lineage_id: Some(id.to_string()),
            depth: Some(0),
            max_depth: None,
            max_fanout: None,
            org_id: None,
            org_name: None,
            org_root_session_id: None,
            created_at: now,
            updated_at: now,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: ExecutionMode::Normal,
            workspace_override: Some(workspace.to_string_lossy().to_string()),
            workspace_isolation: isolation,
            docker_config,
            docker_container_name: None,
            docker_host_workspace_path: None,
            forked_from: None,
            tool_config_override: None,
        })
        .await
        .unwrap();
        drop(db);
    }

    /// #3769 item 1: a fresh `--isolation docker` run stores the default
    /// managed config; `None` would fail with `MissingDockerConfig`.
    #[tokio::test]
    async fn fresh_docker_run_stores_the_default_managed_config() {
        let args = headless_args(&["-p", "hi", "--isolation", "docker"]);
        let runtime = EphemeralHeadlessRuntime::bootstrap(None, &args)
            .await
            .expect("bootstrap fresh docker runtime");
        let metadata = runtime
            .session_repo
            .get_session(&runtime.session_id)
            .await
            .unwrap()
            .expect("session row");
        assert_eq!(metadata.workspace_isolation, WorkspaceIsolationMode::Docker);
        let config = metadata
            .docker_config
            .expect("docker session must store a managed config (#3769 item 1)");
        assert_eq!(config.image.as_deref(), Some(DEFAULT_SESSION_IMAGE));
        drop(runtime);
    }

    /// A fresh host run keeps `docker_config: None` (no behaviour change).
    #[tokio::test]
    async fn fresh_host_run_stores_no_docker_config() {
        let args = headless_args(&["-p", "hi"]);
        let runtime = EphemeralHeadlessRuntime::bootstrap(None, &args)
            .await
            .expect("bootstrap fresh host runtime");
        let metadata = runtime
            .session_repo
            .get_session(&runtime.session_id)
            .await
            .unwrap()
            .expect("session row");
        assert_eq!(metadata.workspace_isolation, WorkspaceIsolationMode::Host);
        assert!(metadata.docker_config.is_none());
        drop(runtime);
    }

    /// #3769 item 2: `--session <id>` without `--isolation` keeps the stored
    /// isolation of the continued Docker session.
    #[tokio::test]
    async fn continued_docker_session_keeps_docker_without_the_flag() {
        let dir = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let profile = dir.path().join("profile.db");
        seed_profile_session(
            &profile,
            "s-docker",
            workspace.path(),
            WorkspaceIsolationMode::Docker,
            Some(DockerWorkspaceConfig::default().with_default_image()),
        )
        .await;

        let mut args = headless_args(&["-p", "hi"]);
        args.session = Some("s-docker".to_string());
        let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&profile), &args)
            .await
            .expect("bootstrap continuation");
        let metadata = runtime
            .session_repo
            .get_session(&runtime.session_id)
            .await
            .unwrap()
            .expect("session row");
        assert_eq!(metadata.id, "s-docker");
        assert_eq!(
            metadata.workspace_isolation,
            WorkspaceIsolationMode::Docker,
            "without --isolation the stored isolation wins (#3769 item 2)"
        );
        assert!(metadata.docker_config.is_some());
        drop(runtime);
    }

    /// #3769 item 2 + AC: an explicit `--isolation host` still overrides the
    /// stored Docker isolation (the pre-#3769 behaviour).
    #[tokio::test]
    async fn explicit_isolation_flag_overrides_the_stored_one() {
        let dir = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let profile = dir.path().join("profile.db");
        seed_profile_session(
            &profile,
            "s-docker",
            workspace.path(),
            WorkspaceIsolationMode::Docker,
            Some(DockerWorkspaceConfig::default().with_default_image()),
        )
        .await;

        let mut args = headless_args(&["-p", "hi", "--isolation", "host"]);
        args.session = Some("s-docker".to_string());
        let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&profile), &args)
            .await
            .expect("bootstrap continuation");
        let metadata = runtime
            .session_repo
            .get_session(&runtime.session_id)
            .await
            .unwrap()
            .expect("session row");
        assert_eq!(metadata.workspace_isolation, WorkspaceIsolationMode::Host);
        drop(runtime);
    }

    /// #3769 item 3: a continued Docker session whose stored config is
    /// missing (created by an older CLI) gets the default managed config.
    #[tokio::test]
    async fn continued_docker_session_backfills_a_missing_config() {
        let dir = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let profile = dir.path().join("profile.db");
        seed_profile_session(
            &profile,
            "s-legacy",
            workspace.path(),
            WorkspaceIsolationMode::Docker,
            None,
        )
        .await;

        let mut args = headless_args(&["-p", "hi"]);
        args.session = Some("s-legacy".to_string());
        let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&profile), &args)
            .await
            .expect("bootstrap continuation");
        let metadata = runtime
            .session_repo
            .get_session(&runtime.session_id)
            .await
            .unwrap()
            .expect("session row");
        let config = metadata
            .docker_config
            .expect("missing docker config must be backfilled (#3769 item 3)");
        assert_eq!(config.image.as_deref(), Some(DEFAULT_SESSION_IMAGE));
        drop(runtime);
    }

    /// #3769 item 5: the ownership decision — only an unowned Docker run
    /// prunes its container; an unreadable profile keeps it (conservative).
    #[test]
    fn only_an_unowned_docker_run_loses_its_container() {
        use ProfileOwnership::*;
        // Host runs never prune, whatever the profile says.
        assert!(!should_remove_run_container(
            WorkspaceIsolationMode::Host,
            RowAbsent
        ));
        assert!(!should_remove_run_container(
            WorkspaceIsolationMode::Host,
            RowPresent
        ));
        assert!(!should_remove_run_container(
            WorkspaceIsolationMode::Host,
            Unreadable
        ));
        // Docker runs prune only when no profile row owns them.
        assert!(should_remove_run_container(
            WorkspaceIsolationMode::Docker,
            RowAbsent
        ));
        assert!(!should_remove_run_container(
            WorkspaceIsolationMode::Docker,
            RowPresent
        ));
        assert!(!should_remove_run_container(
            WorkspaceIsolationMode::Docker,
            Unreadable
        ));
    }

    /// #3769 item 5: the ownership reader against real SQLite files.
    #[tokio::test]
    async fn profile_ownership_reads_the_real_database() {
        let dir = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let profile = dir.path().join("profile.db");
        seed_profile_session(
            &profile,
            "s-owner",
            workspace.path(),
            WorkspaceIsolationMode::Host,
            None,
        )
        .await;
        let missing = dir.path().join("missing.db");

        use ProfileOwnership::*;
        assert_eq!(
            writeback::profile_session_row_ownership(Some(profile.as_path()), "s-owner"),
            RowPresent
        );
        assert_eq!(
            writeback::profile_session_row_ownership(Some(profile.as_path()), "no-such"),
            RowAbsent
        );
        assert_eq!(
            writeback::profile_session_row_ownership(Some(missing.as_path()), "s-owner"),
            RowAbsent,
            "a missing profile file cannot hold a row"
        );
        assert_eq!(
            writeback::profile_session_row_ownership(None, "s-owner"),
            RowAbsent
        );
        assert_eq!(
            writeback::profile_session_row_ownership(Some(dir.path()), "s-owner"),
            Unreadable,
            "a directory is not a readable database"
        );
    }

    /// #3769 item 5 wiring: the full prune path runs without a Docker daemon.
    /// The stubbed container check is `manage_lifecycle: false`, which makes
    /// `remove_runtime_for_session` return Ok before any Docker call.
    #[tokio::test]
    async fn unowned_docker_run_prunes_and_owned_run_keeps() {
        let dir = TempDir::new().unwrap();
        let workspace = TempDir::new().unwrap();
        let ephemeral_db = init_ephemeral_database(&dir.path().join("ephemeral.db"))
            .await
            .unwrap();
        let session_repo: Arc<dyn SessionRepository> =
            Arc::new(SqliteSessionRepository::new(ephemeral_db.clone()));
        let stub_config = DockerWorkspaceConfig {
            manage_lifecycle: Some(false),
            ..Default::default()
        };
        seed_profile_session(
            &dir.path().join("ephemeral.db"),
            "run-1",
            workspace.path(),
            WorkspaceIsolationMode::Docker,
            Some(stub_config.clone()),
        )
        .await;

        // Unowned (no profile database at all): the prune path must run to
        // completion without panicking.
        remove_unowned_run_container(&session_repo, None, "run-1").await;

        // Owned (the profile has the row): the prune path must skip removal.
        let profile_dir = TempDir::new().unwrap();
        let profile = profile_dir.path().join("profile.db");
        seed_profile_session(
            &profile,
            "run-1",
            workspace.path(),
            WorkspaceIsolationMode::Docker,
            None,
        )
        .await;
        remove_unowned_run_container(&session_repo, Some(profile.as_path()), "run-1").await;

        // A host session never reaches the Docker removal path.
        seed_profile_session(
            &dir.path().join("ephemeral.db"),
            "run-host",
            workspace.path(),
            WorkspaceIsolationMode::Host,
            None,
        )
        .await;
        remove_unowned_run_container(&session_repo, None, "run-host").await;
    }
}
