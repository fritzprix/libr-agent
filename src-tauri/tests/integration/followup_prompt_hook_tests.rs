//! Issue #3268 — UserPromptSubmit must run for follow-up prompts that start
//! a workflow, with the same block and `additionalContext` behavior as the
//! first prompt (`start_workflow`). These tests drive the real injection path
//! (`inject_messages_with_dispatcher`) against an approved hook plugin
//! installed in the isolated test data dir (`common::isolate_data_dir`), so
//! the global hook dispatch resolves the plugins directory from the fixture,
//! never from the developer's real data dir.

use crate::common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use serde_json::json;
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_PROCESSES, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::events::{AgentEvent, AgentEventDispatcher};
use tauri_mcp_agent_lib::agent::llm::types::{CompactStateEvent, CompletionCancelRequest};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::session_manager::{
    inject_messages_with_dispatcher, MessageInjectionDeferral,
};
use tauri_mcp_agent_lib::agent::state::{
    AgentSession, CompactionRuntimeState, PendingEventManager,
};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::mcp::MCPServiceProxyManager;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteAssistantRepository,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqlitePlaybookRepository,
    SqliteScheduledTaskRepository, SqliteSessionRepository, SqliteSettingsRepository,
};
use tauri_mcp_agent_lib::{
    init_active_sessions, init_concurrency_gate, init_session_bus, set_assistant_repository,
    set_message_repository, set_pending_queue_repository, set_playbook_repository,
    set_scheduled_task_repository, set_session_repository, set_settings_repository,
};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

/// Serializes whole tests: the isolated plugins dir is process-global, so one
/// test's block hook must never be observed by another test's injection.
static TEST_GUARD: Mutex<()> = Mutex::const_new(());

const ASSISTANT_ID: &str = "followup-hook-test-assistant";

struct Harness {
    session_id: String,
    session_repo: Arc<dyn SessionRepository>,
    active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    proxy_manager: Arc<MCPServiceProxyManager>,
    _temp_dir: tempfile::TempDir,
}

impl Harness {
    async fn new(session_id: &str, status: SessionStatus) -> Self {
        let db = common::setup_test_db_with_migrations().await;
        common::seed_test_assistant(
            &db,
            ASSISTANT_ID,
            "Follow-up Hook Test Assistant",
            json!({"systemPrompt": "follow-up hook test"}),
        )
        .await;

        let session_repo = SqliteSessionRepository::new(db.clone());
        set_session_repository(session_repo.clone());
        set_message_repository(SqliteMessageRepository::new(db.clone()));
        set_playbook_repository(SqlitePlaybookRepository::new(db.clone()));
        set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        set_settings_repository(SqliteSettingsRepository::new(db.clone()));
        set_assistant_repository(SqliteAssistantRepository::new(db.clone()));
        set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));

        init_session_bus(SessionBus::new());
        // Zero active-agent permits: an injected workflow parks at permit
        // acquisition, so no test ever reaches a real LLM request.
        init_concurrency_gate(ConcurrencyGate::new(
            1,
            0,
            DEFAULT_MAX_ACTIVE_PROCESSES,
            DEFAULT_MAX_SUSPENDED_PROCESSES,
        ));

        let active_sessions = Arc::new(RwLock::new(HashMap::new()));
        init_active_sessions(active_sessions.clone());

        session_repo
            .upsert_session(&build_session_metadata(session_id, status.clone()))
            .await
            .expect("session created");
        active_sessions.write().await.insert(
            session_id.to_string(),
            build_agent_session(session_id, status),
        );

        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let session_workspace_manager = Arc::new(
            tauri_mcp_agent_lib::session::SessionManager::new_with_base_dir(
                temp_dir.path().join("session-root"),
            )
            .expect("session manager"),
        );
        let proxy_manager = Arc::new(MCPServiceProxyManager::new(
            Arc::new(db.clone()),
            session_workspace_manager,
        ));

        Self {
            session_id: session_id.to_string(),
            session_repo: Arc::new(session_repo),
            active_sessions,
            proxy_manager,
            _temp_dir: temp_dir,
        }
    }

    async fn in_memory_status(&self) -> SessionStatus {
        self.active_sessions
            .read()
            .await
            .get(&self.session_id)
            .expect("session in memory")
            .metadata
            .status
            .clone()
    }

    async fn in_memory_message_texts(&self) -> Vec<String> {
        let sessions = self.active_sessions.read().await;
        let session = sessions.get(&self.session_id).expect("session in memory");
        let texts: Vec<String> = session
            .messages
            .read()
            .await
            .iter()
            .filter_map(|m| match m.content.first() {
                Some(MCPContent::Text { text }) => Some(text.clone()),
                _ => None,
            })
            .collect();
        texts
    }
}

fn user_message(session_id: &str, text: &str) -> Message {
    let now = chrono::Utc::now().timestamp_millis();
    Message {
        id: uuid::Uuid::new_v4().to_string(),
        session_id: session_id.to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        usage: None,
        prompt_tokens: None,
        attachments: None,
        tool_use: None,
        created_at: now,
        updated_at: now,
        source: None,
        error: None,
        metadata: None,
    }
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Follow-up hook test".to_string()),
        status,
        model: "gpt-4".to_string(),
        provider: "openai".to_string(),
        assistant_id: Some(ASSISTANT_ID.to_string()),
        parent_session_id: None,
        lineage_id: None,
        depth: None,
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
        workspace_override: None,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
    }
}

#[allow(clippy::too_many_lines)]
fn build_agent_session(session_id: &str, status: SessionStatus) -> AgentSession {
    AgentSession {
        metadata: build_session_metadata(session_id, status),
        is_running: false,
        active_permit: None,
        status_transition: Arc::new(RwLock::new(None)),
        transition_lock: Arc::new(tokio::sync::Mutex::new(())),
        cancellation_token: CancellationToken::new(),
        cancel_pending: Arc::new(AtomicBool::new(false)),
        workflow_execution: Arc::new(AtomicU64::new(0)),
        pending_execution: None,
        messages: Arc::new(RwLock::new(Vec::new())),
        cache_initialized: Arc::new(AtomicBool::new(true)),
        last_synced_at: Arc::new(RwLock::new(None)),
        repeated_thinking_retry_count: Arc::new(RwLock::new(0u32)),
        repeated_text_loop_retry_count: Arc::new(RwLock::new(0u32)),
        reasoning_budget_retry_count: Arc::new(RwLock::new(0u32)),
        malformed_tool_markup_retry_count: Arc::new(RwLock::new(0u32)),
        invalid_tool_args_retry_count: Arc::new(RwLock::new(0u32)),
        pending_events: Arc::new(RwLock::new(PendingEventManager::new())),
        pending_approvals: Arc::new(RwLock::new(HashMap::new())),
        pending_user_prompt: tauri_mcp_agent_lib::agent::state::new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: CompactionRuntimeState::new(),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        last_session_context_snapshot: Arc::new(RwLock::new(None)),
        session_context_turns_since_force_fresh: Arc::new(RwLock::new(0u32)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

/// Same contract as the other injection harnesses: the queue paths emit only
/// through `AgentEventDispatcher`, so tests need no app handle.
#[derive(Default)]
struct NoopDispatcher;

impl AgentEventDispatcher for NoopDispatcher {
    fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(unix)]
mod unix_tests {
    use super::*;
    use std::path::PathBuf;
    use tauri_mcp_agent_lib::services::hooks::registry::{
        compute_handler_approval_hashes, save_source_in, PluginSourceManifest,
        USER_PLUGINS_DIR_NAME,
    };
    use tauri_mcp_agent_lib::services::hooks::{
        clear_hook_context, load_hooks_from_root, take_turn_hook_context,
    };

    /// Install an approved hook plugin whose `UserPromptSubmit` handler runs
    /// `command` (a shell snippet) and returns its stdout as hook JSON.
    fn install_user_prompt_plugin(hooks_command: &str) -> PathBuf {
        let data_dir = common::isolate_data_dir();
        let plugins_dir = data_dir.join(USER_PLUGINS_DIR_NAME);
        // Dispatch runs every installed plugin, so each test (serialized by
        // `TEST_GUARD`) starts from an empty plugins dir: otherwise an earlier
        // test's block hook could stop a later test's prompt.
        let _ = std::fs::remove_dir_all(&plugins_dir);
        std::fs::create_dir_all(&plugins_dir).expect("plugins dir");
        // `validate_source_id`: exactly `plugin-` + 16 lowercase hex chars.
        let source_id = format!(
            "plugin-{:016x}",
            uuid::Uuid::new_v4().as_u128() & 0xffff_ffff_ffff_ffff
        );
        let root = plugins_dir.join(&source_id);
        std::fs::create_dir_all(root.join("hooks")).expect("plugin hooks dir");
        let hooks_json = serde_json::json!({
            "hooks": {
                "UserPromptSubmit": [{
                    "hooks": [{ "type": "command", "command": hooks_command }]
                }]
            }
        })
        .to_string();
        std::fs::write(root.join("hooks").join("hooks.json"), &hooks_json).expect("hooks.json");

        let cfg = load_hooks_from_root(&root).expect("load hooks config");
        let hashes = compute_handler_approval_hashes(&root, &cfg);
        save_source_in(
            &plugins_dir,
            PluginSourceManifest {
                mcp_servers: Vec::new(),
                mcp_approved: false,
                source_url: "test://local".to_string(),
                source_id,
                skill_names: vec![],
                hooks: None,
                hooks_approved: true,
                approval_hashes: hashes,
                created_at: 0,
                plugin: None,
                hook_files: vec![],
                inline_hooks: vec![],
                enabled: true,
                installed_commit: None,
            },
        )
        .expect("save plugin source");
        root
    }

    /// A follow-up prompt that starts a workflow fires the `UserPromptSubmit`
    /// hook exactly once, and its `additionalContext` reaches the per-turn
    /// volatile hook context just like the first prompt (#2925 behavior).
    #[tokio::test]
    async fn followup_prompt_fires_user_prompt_hook_once_with_context() {
        let _guard = TEST_GUARD.lock().await;
        let marker = std::env::temp_dir().join(format!(
            "followup-hook-fired-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&marker);
        let command = format!(
            "printf '%s' '{{\"additionalContext\":\"followup-hook-context\"}}'; echo fired >> '{}'",
            marker.display()
        );
        let _root = install_user_prompt_plugin(&command);

        let sid = format!("followup-hook-ok-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Idle).await;

        let dispatcher = NoopDispatcher;
        let outcome = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &dispatcher,
            sid.clone(),
            vec![user_message(&sid, "follow-up question")],
        )
        .await
        .expect("idle session injection should not be blocked");
        assert!(outcome.workflow_started);

        // The hook ran exactly once for this prompt.
        let firings = std::fs::read_to_string(&marker).expect("hook ran");
        assert_eq!(firings.lines().count(), 1, "hook fired more than once");

        // `additionalContext` went into the per-turn volatile context.
        assert_eq!(
            take_turn_hook_context(&sid).as_deref(),
            Some("followup-hook-context")
        );

        // The prompt was persisted and the workflow started.
        assert_eq!(
            harness.in_memory_status().await,
            SessionStatus::Queued,
            "workflow starts: status Queued"
        );
        assert_eq!(
            harness.in_memory_message_texts().await,
            vec!["follow-up question".to_string()]
        );

        clear_hook_context(&sid);
        let _ = std::fs::remove_file(&marker);
    }

    /// A `block` decision stops the follow-up prompt before anything is
    /// persisted: the reason is returned, the message is not queued, and the
    /// workflow does not start.
    #[tokio::test]
    async fn block_decision_stops_followup_prompt() {
        let _guard = TEST_GUARD.lock().await;
        let command =
            "printf '%s' '{\"decision\":\"block\",\"reason\":\"follow-up blocked by test hook\"}'";
        let _root = install_user_prompt_plugin(command);

        let sid = format!("followup-hook-block-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Idle).await;

        let dispatcher = NoopDispatcher;
        let err = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &dispatcher,
            sid.clone(),
            vec![user_message(&sid, "blocked follow-up")],
        )
        .await
        .expect_err("block decision must stop the injection");
        assert_eq!(err, "follow-up blocked by test hook");

        // Nothing persisted, no workflow start.
        assert!(
            harness.in_memory_message_texts().await.is_empty(),
            "blocked prompt must not be persisted"
        );
        assert_eq!(
            harness.in_memory_status().await,
            SessionStatus::Idle,
            "blocked prompt must not start a workflow"
        );
        assert!(take_turn_hook_context(&sid).is_none());

        clear_hook_context(&sid);
    }

    /// An injection that does not start a workflow (session Queued → deferred)
    /// does not fire the hook.
    #[tokio::test]
    async fn deferred_injection_does_not_fire_hook() {
        let _guard = TEST_GUARD.lock().await;
        let marker = std::env::temp_dir().join(format!(
            "followup-hook-deferred-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&marker);
        let command = format!("echo fired >> '{}'", marker.display());
        let _root = install_user_prompt_plugin(&command);

        let sid = format!("followup-hook-deferred-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Queued).await;

        let dispatcher = NoopDispatcher;
        let outcome = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &dispatcher,
            sid.clone(),
            vec![user_message(&sid, "queued follow-up")],
        )
        .await
        .expect("deferred injection returns an outcome");
        assert!(!outcome.workflow_started);
        assert!(
            !marker.exists(),
            "hook must not run for a deferred injection"
        );

        let _ = std::fs::remove_file(&marker);
    }

    /// #3276 G1.1: a second injection that arrives while the (slow) hook of
    /// the first is running defers with `StatusTransition` instead of starting
    /// a second workflow on the same session.
    #[tokio::test]
    async fn concurrent_injection_during_slow_hook_is_deferred() {
        let _guard = TEST_GUARD.lock().await;
        let dir = std::env::temp_dir();
        let started = dir.join(format!(
            "followup-hook-slow-started-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&started);
        let command = format!(
            "touch '{}'; sleep 2; printf '%s' '{{\"additionalContext\":\"slow-hook-context\"}}'",
            started.display()
        );
        let _root = install_user_prompt_plugin(&command);

        let sid = format!("followup-hook-slow-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Idle).await;

        // First injection: its hook takes ~2 s. Run it on its own task.
        let repo = Arc::clone(&harness.session_repo);
        let sessions = Arc::clone(&harness.active_sessions);
        let proxy = Arc::clone(&harness.proxy_manager);
        let sid_for_task = sid.clone();
        let first = tokio::spawn(async move {
            let message = user_message(&sid_for_task, "slow follow-up");
            inject_messages_with_dispatcher(
                &repo,
                &sessions,
                &proxy,
                &NoopDispatcher,
                sid_for_task,
                vec![message],
            )
            .await
        });

        // Wait until the hook process is actually running (the claim is set
        // before the dispatch, so by then the session must be claimed).
        for _ in 0..100 {
            if started.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(started.exists(), "slow hook never started");

        // Second injection during the hook run: deferred, not a second start.
        let second = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &NoopDispatcher,
            sid.clone(),
            vec![user_message(&sid, "racing follow-up")],
        )
        .await
        .expect("deferred injection returns an outcome");
        assert!(
            !second.workflow_started,
            "a second injection must not start a workflow while the hook runs"
        );
        assert_eq!(
            second.deferred_reason,
            Some(MessageInjectionDeferral::StatusTransition)
        );

        // The first injection still starts once its hook finishes.
        let first_outcome = first
            .await
            .expect("first injection task")
            .expect("first injection succeeds");
        assert!(first_outcome.workflow_started);

        let _ = std::fs::remove_file(&started);
    }

    /// #3276 G2.1: dropping the caller's future while the hook runs (a
    /// Session API request is dropped on client disconnect) must still
    /// release the transition claim: the claim guard schedules the clear,
    /// and the **next** injection starts a workflow instead of deferring
    /// on the stale claim until restart.
    #[tokio::test]
    async fn dropped_injection_releases_the_transition_claim() {
        let _guard = TEST_GUARD.lock().await;
        let started = std::env::temp_dir().join(format!(
            "followup-hook-drop-started-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&started);
        // The hook marks that it started, then runs ~2 s — long enough to
        // drop the caller while the hook is in flight.
        let command = format!("touch '{}'; sleep 2", started.display());
        let _root = install_user_prompt_plugin(&command);

        let sid = format!("followup-hook-drop-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Idle).await;

        let repo = Arc::clone(&harness.session_repo);
        let sessions = Arc::clone(&harness.active_sessions);
        let proxy = Arc::clone(&harness.proxy_manager);
        let sid_for_task = sid.clone();
        let first = tokio::spawn(async move {
            let message = user_message(&sid_for_task, "dropped follow-up");
            inject_messages_with_dispatcher(
                &repo,
                &sessions,
                &proxy,
                &NoopDispatcher,
                sid_for_task,
                vec![message],
            )
            .await
        });

        // Wait until the hook process is actually running (the claim is set
        // before the dispatch, so by then the session is claimed).
        for _ in 0..100 {
            if started.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(started.exists(), "hook never started");

        // Drop the caller mid-hook, the way a client disconnect does.
        first.abort();
        let _ = first.await;

        // The guard must release the claim even though no caller is left.
        let mut released = false;
        for _ in 0..100 {
            let transition = harness
                .active_sessions
                .read()
                .await
                .get(&sid)
                .map(|session| Arc::clone(&session.status_transition));
            if let Some(transition) = transition {
                if transition.read().await.is_none() {
                    released = true;
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert!(
            released,
            "the transition claim must be released after the caller is dropped"
        );

        // The next injection is accepted and starts the workflow.
        let outcome = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &NoopDispatcher,
            sid.clone(),
            vec![user_message(&sid, "next follow-up")],
        )
        .await
        .expect("the next injection must not fail");
        assert!(
            outcome.workflow_started,
            "the next injection starts a workflow instead of deferring on a stale claim"
        );

        let _ = std::fs::remove_file(&started);
    }

    /// #3276 G1.1: after a `block` decision the claim is cleared, so the next
    /// prompt is accepted normally.
    #[tokio::test]
    async fn after_block_the_next_prompt_is_accepted() {
        let _guard = TEST_GUARD.lock().await;
        let flag = std::env::temp_dir().join(format!(
            "followup-hook-flag-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&flag);
        // First run blocks (and leaves the flag); later runs allow.
        let command = format!(
            "if [ ! -f '{flag}' ]; then touch '{flag}'; printf '%s' '{{\"decision\":\"block\",\"reason\":\"first blocked\"}}'; else printf '%s' '{{\"additionalContext\":\"second ok\"}}'; fi",
            flag = flag.display()
        );
        let _root = install_user_prompt_plugin(&command);

        let sid = format!("followup-hook-recover-{}", uuid::Uuid::new_v4());
        let harness = Harness::new(&sid, SessionStatus::Idle).await;

        let err = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &NoopDispatcher,
            sid.clone(),
            vec![user_message(&sid, "first follow-up")],
        )
        .await
        .expect_err("first injection is blocked");
        assert_eq!(err, "first blocked");
        assert_eq!(
            harness.in_memory_status().await,
            SessionStatus::Idle,
            "blocked injection must leave the session Idle"
        );

        // The claim was cleared: the next prompt starts.
        let outcome = inject_messages_with_dispatcher(
            &harness.session_repo,
            &harness.active_sessions,
            &harness.proxy_manager,
            &NoopDispatcher,
            sid.clone(),
            vec![user_message(&sid, "second follow-up")],
        )
        .await
        .expect("second injection returns an outcome");
        assert!(
            outcome.workflow_started,
            "after a block the session must accept the next prompt"
        );
        assert_eq!(take_turn_hook_context(&sid).as_deref(), Some("second ok"));

        clear_hook_context(&sid);
        let _ = std::fs::remove_file(&flag);
    }
}
