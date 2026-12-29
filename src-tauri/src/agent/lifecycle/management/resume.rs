use super::status::record_session_error_with_dispatcher;
use crate::agent::context::registry::ContextRegistry;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::session_repository::SessionRepository;
use crate::repositories::{CompactContextRecord, SessionMetadata, SessionStatus};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Result of inspecting a persisted workspace override before resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WorkspaceOverridePrep {
    /// Path is a directory — register it with the session manager when possible.
    Register(PathBuf),
    /// Path is missing or not a directory — keep the preference (path string), use
    /// the default workspace until it returns.
    KeepUnavailable(String),
    /// Session has no override.
    None,
}

/// Decide how to treat `workspace_override` for a resumed session.
pub(crate) fn prepare_workspace_override(
    workspace_override: Option<&str>,
) -> WorkspaceOverridePrep {
    let Some(raw) = workspace_override else {
        return WorkspaceOverridePrep::None;
    };
    let path = PathBuf::from(raw);
    if path.is_dir() {
        WorkspaceOverridePrep::Register(path)
    } else {
        WorkspaceOverridePrep::KeepUnavailable(raw.to_string())
    }
}

/// Load session metadata for resume (repository lookup only).
pub(crate) async fn load_session_for_resume(
    session_repo: &Arc<dyn SessionRepository>,
    session_id: &str,
) -> Result<SessionMetadata, String> {
    session_repo
        .get_session(session_id)
        .await
        .map_err(|e| format!("Failed to get session: {}", e))?
        .ok_or_else(|| format!("Session not found: {}", session_id))
}

/// #3866: the session metadata fields that change the frozen prompt
/// snapshot (#3792). The resolved `AgentConfig` is keyed by the assistant
/// binding (`assistant_id`), so a binding change counts as an
/// `agent_config` change here.
fn prompt_affecting_metadata_changed(old: &SessionMetadata, new: &SessionMetadata) -> bool {
    old.name != new.name
        || old.model != new.model
        || old.provider != new.provider
        || old.assistant_id != new.assistant_id
        || old.workspace_override != new.workspace_override
}

/// Apply a resume into the in-memory active map.
///
/// When the session is already loaded, metadata is replaced and the stable
/// prompt cache is cleared **only when prompt-affecting metadata changed**
/// (#3866): a plain pause→resume keeps the `#3792` frozen snapshot, while a
/// changed `name`, `model`, `provider`, assistant binding, or
/// `workspace_override` forces a rebuild on the next LLM call. Transient
/// fields (running state, messages, cancellation) stay untouched. The live
/// `status` and `status_reason` also stay: a resume must not overwrite them
/// with a stored row that may predate startup recovery (#3210). A freshly
/// loaded session cannot have a running workflow, so a stored `Busy` crash
/// marker is repaired to `Paused` — the same target startup recovery uses.
pub(crate) async fn activate_resumed_session(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session: &SessionMetadata,
    compact_context_record: Option<CompactContextRecord>,
) {
    let session_id = session.id.as_str();
    let mut active = active_sessions.write().await;
    if let Some(existing_session) = active.get_mut(session_id) {
        log::info!(
            "Session {} already active in memory, updating metadata only",
            session_id
        );
        let live_status = existing_session.metadata.status.clone();
        let live_status_reason = existing_session.metadata.status_reason.clone();
        let prompt_metadata_changed =
            prompt_affecting_metadata_changed(&existing_session.metadata, session);
        existing_session.metadata = session.clone();
        existing_session.metadata.status = live_status;
        existing_session.metadata.status_reason = live_status_reason;
        // #3866: invalidate the cached stable prompt only when
        // prompt-affecting metadata (name, model, provider, assistant
        // binding, workspace override) actually changed — an unchanged
        // resume must not drop the #3792 frozen prompt/tools snapshot.
        if prompt_metadata_changed {
            *existing_session.cached_stable_prompt.write().await = None;
        }
        crate::agent::lifecycle::set_compact_context_if_loaded(
            existing_session,
            compact_context_record,
        )
        .await;
    } else {
        log::info!(
            "Session {} not in memory, initializing new active session state",
            session_id
        );
        // #3210 G1.1: a freshly loaded session cannot have a running workflow
        // in this process, so a stored `Busy` is a crash marker — but only
        // when no other live backend serves the profile. There that Busy may
        // be its running session, so it stays untouched (same rule as startup
        // recovery, #2855); the injection guard applies the same gate.
        let repair_allowed = crate::agent::lifecycle::stale_busy_repair_allowed();
        let mut loaded = session.clone();
        loaded.status = cold_load_status(loaded.status, repair_allowed);
        if loaded.status != session.status {
            log::warn!(
                "Repairing stale Busy status to Paused for freshly resumed session {} (#3210)",
                session_id
            );
        } else if loaded.status == SessionStatus::Busy {
            log::info!(
                "Keeping Busy status for freshly resumed session {}: another live backend serves this profile (#3210)",
                session_id
            );
        }
        // Resume historically initializes an empty registry (caller arg unused).
        active.insert(
            session_id.to_string(),
            AgentSession::new(
                loaded,
                Arc::new(ContextRegistry::new()),
                compact_context_record,
            ),
        );
    }
}

/// #3210: the cold-load status rule, pure so the other-backend case is
/// testable without a live backend record.
fn cold_load_status(stored: SessionStatus, repair_allowed: bool) -> SessionStatus {
    match stored {
        SessionStatus::Busy if repair_allowed => SessionStatus::Paused,
        other => other,
    }
}

/// #3728: ensure the default session workspace + scratch directories exist on
/// resume, the same way session creation does (`AgentSessionManager::
/// ensure_default_session_workspace_dir`). Takes the directory service
/// directly so the behavior is testable without the global session manager.
/// Lenient: a creation failure is logged; the shell temp-env injection still
/// falls back to the OS temp directory (#3728, workspace utils).
fn ensure_default_dirs_on_resume(
    directory_service: &crate::services::session_directory_service::SessionDirectoryService,
    session_id: &str,
) {
    if let Err(error) = directory_service.ensure_workspace_dir(session_id) {
        log::warn!(
            "Failed to ensure default session directories for resumed session {session_id}: {error}"
        );
    }
}

/// Resume an existing session by loading it into active sessions
#[allow(dead_code)]
pub async fn resume_session(
    session_repo: &Arc<dyn SessionRepository>,
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: &Arc<MCPServiceProxyManager>,
    events: Arc<dyn AgentEventDispatcher>,
    _context_registry: Arc<ContextRegistry>,
    session_id: &str,
) -> Result<SessionMetadata, String> {
    let session = load_session_for_resume(session_repo, session_id).await?;

    // #3728: a resumed session must have its default workspace + scratch
    // directories in place before any shell starts: the temp-env injection
    // reads the scratch path, and sessions created before #2946 (or whose
    // scratch dir was removed outside LibrAgent) have none. Lenient by
    // design — the temp-env injection still falls back to the OS temp
    // directory when creation fails (workspace utils, #3728).
    if let Ok(session_manager) = crate::session::get_session_manager() {
        ensure_default_dirs_on_resume(session_manager.get_directory_service(), session_id);
    }

    match prepare_workspace_override(session.workspace_override.as_deref()) {
        WorkspaceOverridePrep::Register(path) => {
            if let Ok(session_manager) = crate::session::get_session_manager() {
                if let Err(e) = session_manager
                    .register_session_override(session_id, path)
                    .await
                {
                    log::warn!(
                        "Failed to pre-register workspace override for resumed session {}: {}",
                        session_id,
                        e
                    );
                }
            }
        }
        WorkspaceOverridePrep::KeepUnavailable(workspace_override) => {
            // Keep the preference — transient path unavailability must not wipe it.
            log::warn!(
                "Persisted workspace override '{}' for session {} is unavailable or not a directory; \
                 keeping the preference and falling back to the default workspace until it returns.",
                workspace_override,
                session_id
            );
        }
        WorkspaceOverridePrep::None => {}
    }

    if session.workspace_isolation
        == crate::models::workspace_isolation::WorkspaceIsolationMode::Docker
    {
        if session.status == SessionStatus::Provisioning {
            crate::services::docker_provisioning::ensure_provisioning_task_for_session(
                &crate::services::docker_provisioning::DockerProvisioningDeps::production(
                    Arc::clone(session_repo),
                    Arc::clone(active_sessions),
                    Arc::clone(proxy_manager),
                    Arc::clone(&events),
                ),
                &session,
            )
            .await?;
        } else if let Err(error) =
            crate::services::WorkspaceRuntimeManager::ensure_runtime_cached(&session).await
        {
            // Store this failure: an older reason may name a different cause.
            let reason =
                crate::services::docker_provisioning::failure_reason(&session, &error.to_string());
            if let Err(record_error) = record_session_error_with_dispatcher(
                session_repo,
                active_sessions,
                events.as_ref(),
                session_id,
                &reason,
            )
            .await
            {
                log::warn!(
                    "Failed to record Docker runtime failure for session {}: {}",
                    session_id,
                    record_error
                );
            }
            return Err(reason);
        }
    }

    // Deserialize agent config (live assistant settings + session lineage)
    // SSOT: MCP activation is session → assistant → mcpServerIds.
    let (tool_ids, mcp_server_ids) = crate::agent::resolve_session_mcp_bindings(&session).await?;

    // Load compact context if exists (SP17)
    let compact_context_record =
        crate::agent::lifecycle::load_compact_context_record(session_id, "session resume").await?;

    activate_resumed_session(active_sessions, &session, compact_context_record).await;

    // MCP proxy creation (incl. HTTP startup) must not block session UI.
    // Workflow soft-waits via ensure_proxy_ready; discovery surfaces via runtime-state events.
    crate::agent::lifecycle::spawn_create_proxy_for_session(
        Arc::clone(proxy_manager),
        Arc::clone(&events),
        session_id.to_string(),
        tool_ids,
        mcp_server_ids,
    )
    .await;

    log::info!("Resumed agent session: {}", session_id);

    crate::services::hooks::spawn_session_start(
        session_id,
        crate::services::hooks::SessionStartSource::Resume,
    );

    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::llm::prompt::CachedPromptSnapshot;
    use crate::repositories::InMemorySessionRepository;
    use tempfile::TempDir;

    fn host_session(id: &str, workspace_override: Option<String>) -> SessionMetadata {
        SessionMetadata {
            workspace_override,
            workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
            name: Some(format!("resume-{id}")),
            ..SessionMetadata::test_fixture(id)
        }
    }

    #[test]
    fn prepare_workspace_override_registers_an_existing_directory() {
        let dir = TempDir::new().expect("tempdir");
        let prep = prepare_workspace_override(Some(dir.path().to_str().expect("utf8")));
        assert_eq!(
            prep,
            WorkspaceOverridePrep::Register(dir.path().to_path_buf())
        );
    }

    #[test]
    fn prepare_workspace_override_keeps_unavailable_paths() {
        let dir = TempDir::new().expect("tempdir");
        let missing = dir.path().join("gone");
        let missing_str = missing.to_str().expect("utf8");
        assert_eq!(
            prepare_workspace_override(Some(missing_str)),
            WorkspaceOverridePrep::KeepUnavailable(missing_str.to_string())
        );

        let file = dir.path().join("file.txt");
        std::fs::write(&file, b"x").expect("write");
        let file_str = file.to_str().expect("utf8");
        assert_eq!(
            prepare_workspace_override(Some(file_str)),
            WorkspaceOverridePrep::KeepUnavailable(file_str.to_string())
        );

        assert_eq!(
            prepare_workspace_override(None),
            WorkspaceOverridePrep::None
        );
    }

    #[tokio::test]
    async fn load_session_for_resume_returns_not_found_for_a_missing_session() {
        let repo: Arc<dyn SessionRepository> = Arc::new(InMemorySessionRepository::new());
        let err = load_session_for_resume(&repo, "does-not-exist")
            .await
            .expect_err("missing session");
        assert!(err.contains("Session not found: does-not-exist"), "{err}");
    }

    #[tokio::test]
    async fn load_session_for_resume_returns_stored_metadata() {
        let repo = Arc::new(InMemorySessionRepository::new());
        let stored = host_session("resume-me", Some("/tmp/kept-override".to_string()));
        repo.upsert_session(&stored).await.expect("upsert");
        let repo: Arc<dyn SessionRepository> = repo;
        let loaded = load_session_for_resume(&repo, "resume-me")
            .await
            .expect("found");
        assert_eq!(loaded.id, "resume-me");
        assert_eq!(
            loaded.workspace_override.as_deref(),
            Some("/tmp/kept-override")
        );
    }

    #[tokio::test]
    async fn activate_resumed_session_updates_metadata_and_clears_stable_prompt_cache() {
        let session_id = "already-active";
        let stored = host_session(session_id, None);
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        let active = AgentSession::new(
            SessionMetadata {
                name: Some("stale-name".to_string()),
                ..host_session(session_id, None)
            },
            Arc::new(ContextRegistry::new()),
            None,
        );
        *active.cached_stable_prompt.write().await = Some(CachedPromptSnapshot {
            source_key: "stale-key".to_string(),
            stable_prefix: "stale-stable-prompt".to_string(),
            cacheable_context: None,
            tools: None,
        });
        active_sessions
            .write()
            .await
            .insert(session_id.to_string(), active);

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        let loaded = guard.get(session_id).expect("still active");
        assert_eq!(
            loaded.metadata.name.as_deref(),
            Some("resume-already-active")
        );
        assert!(
            loaded.cached_stable_prompt.read().await.is_none(),
            "resume must invalidate the cached stable prompt"
        );
    }

    /// #3866: a plain pause→resume with unchanged prompt-affecting metadata
    /// must keep the #3792 frozen prompt/tools snapshot.
    #[tokio::test]
    async fn activate_resumed_session_keeps_stable_prompt_when_metadata_unchanged() {
        let session_id = "already-active-unchanged";
        let stored = host_session(session_id, None);
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        let active = AgentSession::new(
            host_session(session_id, None),
            Arc::new(ContextRegistry::new()),
            None,
        );
        *active.cached_stable_prompt.write().await = Some(CachedPromptSnapshot {
            source_key: "frozen-key".to_string(),
            stable_prefix: "frozen-stable-prompt".to_string(),
            cacheable_context: None,
            tools: None,
        });
        active_sessions
            .write()
            .await
            .insert(session_id.to_string(), active);

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        let loaded = guard.get(session_id).expect("still active");
        let snapshot = loaded.cached_stable_prompt.read().await;
        assert!(
            snapshot.is_some(),
            "an unchanged resume must keep the frozen stable prompt"
        );
        assert_eq!(
            snapshot.as_ref().expect("snapshot").source_key,
            "frozen-key"
        );
    }

    /// #3866: changing prompt-affecting metadata (here the model) on resume
    /// must still clear the frozen snapshot.
    #[tokio::test]
    async fn activate_resumed_session_clears_stable_prompt_when_prompt_metadata_changes() {
        let session_id = "already-active-changed";
        let stored = SessionMetadata {
            model: "gpt-5.4".to_string(),
            provider: "anthropic".to_string(),
            ..host_session(session_id, None)
        };
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        let active = AgentSession::new(
            host_session(session_id, None),
            Arc::new(ContextRegistry::new()),
            None,
        );
        *active.cached_stable_prompt.write().await = Some(CachedPromptSnapshot {
            source_key: "frozen-key".to_string(),
            stable_prefix: "frozen-stable-prompt".to_string(),
            cacheable_context: None,
            tools: None,
        });
        active_sessions
            .write()
            .await
            .insert(session_id.to_string(), active);

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        let loaded = guard.get(session_id).expect("still active");
        assert!(
            loaded.cached_stable_prompt.read().await.is_none(),
            "a model/provider change on resume must invalidate the cached stable prompt"
        );
        assert_eq!(
            loaded.metadata.model, "gpt-5.4",
            "the changed metadata still updates"
        );
    }

    #[tokio::test]
    async fn activate_resumed_session_inserts_when_not_already_loaded() {
        let session_id = "cold-resume";
        let stored = host_session(session_id, None);
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        assert!(guard.contains_key(session_id));
        assert_eq!(
            guard
                .get(session_id)
                .expect("loaded")
                .metadata
                .name
                .as_deref(),
            Some("resume-cold-resume")
        );
    }

    #[tokio::test]
    async fn activate_resumed_session_keeps_live_status_of_an_active_session() {
        // #3210: a stored row that predates startup recovery (Busy crash
        // marker) must not overwrite the live status of an active session.
        let session_id = "already-active-status";
        let stored = SessionMetadata {
            status: SessionStatus::Busy,
            status_reason: Some("crash marker".to_string()),
            ..host_session(session_id, None)
        };
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        let active = AgentSession::new(
            SessionMetadata {
                status: SessionStatus::Paused,
                status_reason: Some("recovered".to_string()),
                ..host_session(session_id, None)
            },
            Arc::new(ContextRegistry::new()),
            None,
        );
        active_sessions
            .write()
            .await
            .insert(session_id.to_string(), active);

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        let loaded = guard.get(session_id).expect("still active");
        assert_eq!(
            loaded.metadata.status,
            SessionStatus::Paused,
            "the live status must survive a resume that carries a stale stored status"
        );
        assert_eq!(
            loaded.metadata.status_reason.as_deref(),
            Some("recovered"),
            "the live status reason must survive too"
        );
        assert_eq!(
            loaded.metadata.name.as_deref(),
            Some("resume-already-active-status"),
            "stored fields such as the name still update"
        );
        assert!(!loaded.is_running);
    }

    #[tokio::test]
    async fn activate_resumed_session_repairs_stale_busy_on_cold_load() {
        // #3210: a freshly loaded session cannot be running in this process,
        // so a stored Busy is a crash marker and must not block injections.
        let session_id = "cold-resume-stale-busy";
        let stored = SessionMetadata {
            status: SessionStatus::Busy,
            ..host_session(session_id, None)
        };
        let active_sessions = Arc::new(RwLock::new(HashMap::new()));

        activate_resumed_session(&active_sessions, &stored, None).await;

        let guard = active_sessions.read().await;
        let loaded = guard.get(session_id).expect("loaded");
        assert_eq!(
            loaded.metadata.status,
            SessionStatus::Paused,
            "a stored Busy must be repaired to Paused on cold load"
        );
        assert!(!loaded.is_running);
    }

    #[test]
    fn cold_load_status_repairs_stale_busy_only_without_another_backend() {
        // #3210 G1.1: with another live backend on the profile, that Busy
        // may be its running workflow, so the repair must not apply.
        assert_eq!(
            cold_load_status(SessionStatus::Busy, true),
            SessionStatus::Paused
        );
        assert_eq!(
            cold_load_status(SessionStatus::Busy, false),
            SessionStatus::Busy,
            "another live backend owns the Busy session; keep it untouched"
        );
        assert_eq!(
            cold_load_status(SessionStatus::Idle, true),
            SessionStatus::Idle
        );
        assert_eq!(
            cold_load_status(SessionStatus::Paused, false),
            SessionStatus::Paused
        );
    }

    // #3728: resuming a session whose scratch dir was removed must recreate
    // it, and the shell's first $TMPDIR write must succeed — the exact
    // failure observed on sessions created before #2946.
    #[test]
    fn resumed_session_with_removed_scratch_dir_gets_a_writable_tmpdir() {
        let temp = TempDir::new().expect("tempdir");
        let manager = crate::session::SessionManager::new_with_base_dir(temp.path().to_path_buf())
            .expect("session manager");
        let session_id = "pre-2946-session";
        let service = manager.get_directory_service();
        service
            .ensure_workspace_dir(session_id)
            .expect("session creation ensures the dirs");
        let scratch = service.get_scratch_dir_unverified(session_id);
        std::fs::remove_dir_all(&scratch).expect("remove scratch dir");
        assert!(!scratch.exists(), "precondition: scratch dir removed");

        // The two resume-side pieces, in resume order: ensure the default
        // dirs, then inject the shell temp env.
        ensure_default_dirs_on_resume(service, session_id);
        let mut env = std::collections::HashMap::new();
        crate::mcp::builtin::workspace::utils::set_host_session_temp_env(
            &manager, session_id, &mut env,
        );

        let tmpdir = env.get("TMPDIR").expect("TMPDIR injected");
        assert_eq!(
            std::path::Path::new(tmpdir),
            scratch.as_path(),
            "TMPDIR must point at the recreated scratch directory"
        );
        let first_write = std::path::Path::new(tmpdir).join("regression-rust.log");
        std::fs::write(&first_write, b"first write after resume")
            .expect("first $TMPDIR write succeeds");
        assert!(first_write.is_file());
    }
}
