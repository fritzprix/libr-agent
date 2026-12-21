//! Issue #3753 — Edit a user message: remove that message and every later
//! message (idle only), drop a compact context anchored inside the removed
//! range, then re-add the edited message and re-run the agent from that
//! point.
//!
//! These tests drive the real manager path (`AgentSessionManager::edit_user_message`)
//! against an isolated in-memory SQLite database and the real Sqlite
//! repositories, so the removal, the compact-context cleanup, and the rerun
//! injection are all exercised end-to-end.
//!
//! The harness installs process-global state (repositories, active sessions,
//! isolated data dir), so the tests serialize on `TEST_GUARD`.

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
use tauri_mcp_agent_lib::agent::repositories::AgentRepositories;
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::session_manager::AgentSessionManager;
use tauri_mcp_agent_lib::agent::state::{
    new_user_prompt_slot, AgentSession, CompactionPhase, CompactionRuntimeState,
    PendingEventManager,
};
use tauri_mcp_agent_lib::agent::workflow::EditUserMessagePlan;
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::mcp::MCPServiceProxyManager;
use tauri_mcp_agent_lib::models::chat::Message;
use tauri_mcp_agent_lib::repositories::{
    CompactContextRecord, CompactContextRepository, MessageRepository, SessionMetadata,
    SessionRepository, SessionStatus, SqliteAssistantRepository, SqliteCompactContextRepository,
    SqliteMessageRepository, SqlitePendingQueueRepository, SqlitePlaybookRepository,
    SqliteScheduledTaskRepository, SqliteSessionRepository, SqliteSettingsRepository,
};
use tauri_mcp_agent_lib::{
    init_active_sessions, init_concurrency_gate, init_session_bus, set_assistant_repository,
    set_compact_context_repository, set_message_repository, set_pending_queue_repository,
    set_playbook_repository, set_scheduled_task_repository, set_session_repository,
    set_settings_repository,
};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;

/// Serializes whole tests: the repository globals, the active-session global,
/// and the isolated data dir are process-wide, so one test's harness must
/// never be observed by another test's manager call.
static TEST_GUARD: Mutex<()> = Mutex::const_new(());

const ASSISTANT_ID: &str = "edit-user-message-test-assistant";

/// Records emitted agent events so tests can assert `MessagesRemoved`
/// payloads. `emit_agent_event` is synchronous, hence the std mutex.
#[derive(Default)]
struct RecordingDispatcher {
    events: std::sync::Mutex<Vec<AgentEvent>>,
}

impl RecordingDispatcher {
    fn messages_removed_ids(&self) -> Vec<Vec<String>> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter_map(|event| match event {
                AgentEvent::MessagesRemoved { message_ids, .. } => Some(message_ids.clone()),
                _ => None,
            })
            .collect()
    }
}

impl AgentEventDispatcher for RecordingDispatcher {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
        Ok(())
    }

    fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(&self, _request: CompletionCancelRequest) -> Result<(), String> {
        Ok(())
    }
}

struct Harness {
    session_id: String,
    active_sessions: Arc<RwLock<HashMap<String, AgentSession>>>,
    manager: AgentSessionManager,
    message_repo: SqliteMessageRepository,
    compact_repo: SqliteCompactContextRepository,
    dispatcher: Arc<RecordingDispatcher>,
    _temp_dir: tempfile::TempDir,
}

impl Harness {
    async fn new(session_id: &str, status: SessionStatus) -> Self {
        let db = common::setup_test_db_with_migrations().await;
        common::seed_test_assistant(
            &db,
            ASSISTANT_ID,
            "Edit User Message Test Assistant",
            json!({"systemPrompt": "edit user message test"}),
        )
        .await;

        let session_repo = SqliteSessionRepository::new(db.clone());
        set_session_repository(session_repo.clone());
        let message_repo = SqliteMessageRepository::new(db.clone());
        set_message_repository(message_repo.clone());
        set_playbook_repository(SqlitePlaybookRepository::new(db.clone()));
        set_pending_queue_repository(SqlitePendingQueueRepository::new(db.clone()));
        set_settings_repository(SqliteSettingsRepository::new(db.clone()));
        set_assistant_repository(SqliteAssistantRepository::new(db.clone()));
        set_scheduled_task_repository(SqliteScheduledTaskRepository::new(db.clone()));
        let compact_repo = SqliteCompactContextRepository::new(db.clone());
        set_compact_context_repository(compact_repo.clone());

        init_session_bus(SessionBus::new());
        // Process concurrency gate only (#3482); session agent permits removed.
        init_concurrency_gate(ConcurrencyGate::new(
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

        let dispatcher_recorder = Arc::new(RecordingDispatcher::default());
        // `.clone()` on the recorder (not `Arc::clone(&recorder)`) so the
        // unsize coercion to the trait object applies: with an expected
        // `Arc<dyn AgentEventDispatcher>`, `Arc::clone` infers the wrong
        // `Self` and fails with E0308 (#3754 G1.1).
        let dispatcher: Arc<dyn AgentEventDispatcher> = dispatcher_recorder.clone();
        let manager = AgentSessionManager::new_with_repositories(
            dispatcher,
            proxy_manager,
            AgentRepositories::new(Arc::new(session_repo)),
            active_sessions.clone(),
        );

        Self {
            session_id: session_id.to_string(),
            active_sessions,
            manager,
            message_repo,
            compact_repo,
            dispatcher: dispatcher_recorder,
            _temp_dir: temp_dir,
        }
    }

    /// Seed the database transcript (the source of truth for the edit path).
    async fn seed_db_messages(&self, messages: Vec<Message>) {
        self.message_repo
            .insert_many(messages)
            .await
            .expect("seed messages");
    }

    /// Mirror a transcript into the in-memory cache, like a live session.
    async fn seed_cache_messages(&self, messages: Vec<Message>) {
        let sessions = self.active_sessions.read().await;
        let session = sessions.get(&self.session_id).expect("session in memory");
        *session.messages.write().await = messages;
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

    async fn in_memory_message_ids(&self) -> Vec<String> {
        let sessions = self.active_sessions.read().await;
        let session = sessions.get(&self.session_id).expect("session in memory");
        // Bind the collected ids to a local before returning: with the
        // `collect()` as the tail expression the borrow of `sessions` does
        // not live long enough (E0597, #3754 G1.1).
        let ids: Vec<String> = session
            .messages
            .read()
            .await
            .iter()
            .map(|message| message.id.clone())
            .collect();
        ids
    }

    /// Read the full database transcript oldest-first, paging exactly like
    /// the production edit path does.
    async fn db_message_ids(&self) -> Vec<String> {
        let mut ids = Vec::new();
        let mut after_row_id = None;
        loop {
            let page = self
                .message_repo
                .get_messages_after_rowid(&self.session_id, after_row_id, 500)
                .await
                .expect("page messages");
            ids.extend(page.items.iter().map(|message| message.id.clone()));
            if !page.has_more {
                break;
            }
            after_row_id = page.last_row_id;
        }
        ids
    }
}

fn build_session_metadata(session_id: &str, status: SessionStatus) -> SessionMetadata {
    let now = chrono::Utc::now().timestamp_millis();
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Edit user message test".to_string()),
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
        tool_config_override: None,
    }
}

fn build_message(session_id: &str, id: &str, role: &str, created_at: i64) -> Message {
    Message {
        id: id.to_string(),
        session_id: session_id.to_string(),
        role: role.to_string(),
        content: vec![MCPContent::Text {
            text: format!("text-{id}"),
        }],
        tool_calls: None,
        tool_call_id: None,
        is_streaming: Some(false),
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at,
        updated_at: created_at,
        source: None,
        error: None,
        metadata: None,
    }
}

#[allow(clippy::too_many_lines)]
fn build_agent_session(session_id: &str, status: SessionStatus) -> AgentSession {
    AgentSession {
        metadata: build_session_metadata(session_id, status),
        is_running: false,
        waiting_for_slot: false,

        provider_llm_permit: None,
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
        pending_user_prompt: new_user_prompt_slot(),
        context_registry: Arc::new(ContextRegistry::new()),
        compact_context: Arc::new(RwLock::new(None)),
        compaction: CompactionRuntimeState::with_test_state(CompactionPhase::Idle, None),
        expected_response_id: Arc::new(RwLock::new(None)),
        cached_stable_prompt: Arc::new(RwLock::new(None)),
        last_completion_request: Arc::new(RwLock::new(None)),
        last_submitted_input_message_id: Arc::new(RwLock::new(None)),
        session_context_epoch: Arc::new(RwLock::new(None)),
        tool_loop_resample_attempts: Arc::new(RwLock::new(HashMap::new())),
        tool_poll_trackers: Arc::new(RwLock::new(HashMap::new())),
        max_input_context_override: None,
        max_output_tokens_override: None,
    }
}

/// The happy path: editing `u2` removes `u2` and the later `a2`, keeps the
/// earlier messages, re-adds the edited message, and starts the rerun
/// (the idle session moves to Queued through the injection path).
#[tokio::test]
async fn edit_removes_later_messages_and_reruns_from_the_edited_point() {
    let _guard = TEST_GUARD.lock().await;
    let sid = format!("edit-ok-{}", uuid::Uuid::new_v4());
    let harness = Harness::new(&sid, SessionStatus::Idle).await;

    let transcript = vec![
        build_message(&sid, "u1", "user", 1),
        build_message(&sid, "a1", "assistant", 2),
        build_message(&sid, "u2", "user", 3),
        build_message(&sid, "a2", "assistant", 4),
    ];
    harness.seed_db_messages(transcript.clone()).await;
    harness.seed_cache_messages(transcript).await;

    let edited = build_message(&sid, "u2-new", "user", 5);
    let plan: EditUserMessagePlan = harness
        .manager
        .edit_user_message(sid.clone(), "u2".to_string(), edited)
        .await
        .expect("editing an idle session's user message succeeds");

    assert_eq!(plan.edited_message_id, "u2");
    assert_eq!(
        plan.deleted_message_ids,
        vec!["u2".to_string(), "a2".to_string()]
    );

    // Database: earlier messages stay, the edited range is gone, and the
    // re-added message is persisted by the rerun injection.
    assert_eq!(
        harness.db_message_ids().await,
        vec!["u1".to_string(), "a1".to_string(), "u2-new".to_string()]
    );
    // The in-memory cache matches the database.
    assert_eq!(
        harness.in_memory_message_ids().await,
        vec!["u1".to_string(), "a1".to_string(), "u2-new".to_string()]
    );
    // The rerun started: the injection moved the idle session to Queued.
    assert_eq!(
        harness.in_memory_status().await,
        SessionStatus::Queued,
        "the rerun must start a workflow from the edited point"
    );
    // The removal was announced with exactly the deleted ids.
    assert_eq!(
        harness.dispatcher.messages_removed_ids(),
        vec![vec!["u2".to_string(), "a2".to_string()]]
    );
}

/// A busy session rejects the edit and nothing changes.
#[tokio::test]
async fn edit_rejects_busy_session_without_changing_anything() {
    let _guard = TEST_GUARD.lock().await;
    let sid = format!("edit-busy-{}", uuid::Uuid::new_v4());
    let harness = Harness::new(&sid, SessionStatus::Busy).await;

    let transcript = vec![
        build_message(&sid, "u1", "user", 1),
        build_message(&sid, "a1", "assistant", 2),
    ];
    harness.seed_db_messages(transcript.clone()).await;
    harness.seed_cache_messages(transcript).await;

    let err = harness
        .manager
        .edit_user_message(
            sid.clone(),
            "u1".to_string(),
            build_message(&sid, "u1-new", "user", 3),
        )
        .await
        .expect_err("busy sessions must reject the edit");
    assert!(err.contains("must be Idle"), "unexpected error: {err}");

    assert_eq!(
        harness.db_message_ids().await,
        vec!["u1".to_string(), "a1".to_string()],
        "the transcript must not change"
    );
    assert_eq!(harness.in_memory_status().await, SessionStatus::Busy);
    assert!(harness.dispatcher.messages_removed_ids().is_empty());
}

/// An assistant message (or any non-external-user message) rejects the edit
/// and nothing changes.
#[tokio::test]
async fn edit_rejects_non_user_message_without_changing_anything() {
    let _guard = TEST_GUARD.lock().await;
    let sid = format!("edit-not-user-{}", uuid::Uuid::new_v4());
    let harness = Harness::new(&sid, SessionStatus::Idle).await;

    let transcript = vec![
        build_message(&sid, "u1", "user", 1),
        build_message(&sid, "a1", "assistant", 2),
    ];
    harness.seed_db_messages(transcript.clone()).await;
    harness.seed_cache_messages(transcript).await;

    let err = harness
        .manager
        .edit_user_message(
            sid.clone(),
            "a1".to_string(),
            build_message(&sid, "a1-new", "user", 3),
        )
        .await
        .expect_err("assistant messages must reject the edit");
    assert!(
        err.contains("not an external user message"),
        "unexpected error: {err}"
    );

    assert_eq!(
        harness.db_message_ids().await,
        vec!["u1".to_string(), "a1".to_string()],
        "the transcript must not change"
    );
    assert_eq!(harness.in_memory_status().await, SessionStatus::Idle);
    assert!(harness.dispatcher.messages_removed_ids().is_empty());
}

/// A compact context whose anchor (`to_id`) is inside the deletion set
/// summarizes messages that no longer exist: it is dropped from both the
/// database and the in-memory session together with the deletion.
#[tokio::test]
async fn edit_drops_compact_context_when_its_anchor_is_deleted() {
    let _guard = TEST_GUARD.lock().await;
    let sid = format!("edit-compact-{}", uuid::Uuid::new_v4());
    let harness = Harness::new(&sid, SessionStatus::Idle).await;

    let transcript = vec![
        build_message(&sid, "u1", "user", 1),
        build_message(&sid, "a1", "assistant", 2),
        build_message(&sid, "u2", "user", 3),
        build_message(&sid, "a2", "assistant", 4),
    ];
    harness.seed_db_messages(transcript.clone()).await;
    harness.seed_cache_messages(transcript).await;

    // Anchor the compact context at `a2`, inside the deletion set.
    let record = CompactContextRecord {
        id: "cc-1".to_string(),
        session_id: sid.clone(),
        to_id: "a2".to_string(),
        condensed_count: Some(2),
        summary: "earlier conversation".to_string(),
        created_at: 10,
    };
    harness
        .compact_repo
        .upsert(&record)
        .await
        .expect("compact context upsert");
    {
        let sessions = harness.active_sessions.read().await;
        let session = sessions.get(&sid).expect("session in memory");
        *session.compact_context.write().await = Some(record.clone());
    }

    let plan = harness
        .manager
        .edit_user_message(
            sid.clone(),
            "u2".to_string(),
            build_message(&sid, "u2-new", "user", 5),
        )
        .await
        .expect("editing an idle session's user message succeeds");
    assert_eq!(
        plan.deleted_message_ids,
        vec!["u2".to_string(), "a2".to_string()]
    );

    // Database record gone.
    assert!(
        harness
            .compact_repo
            .get_by_session_id(&sid)
            .await
            .expect("compact context lookup")
            .is_none(),
        "the compact context record must be deleted"
    );
    // In-memory slot gone.
    {
        let sessions = harness.active_sessions.read().await;
        let session = sessions.get(&sid).expect("session in memory");
        assert!(
            session.compact_context.read().await.is_none(),
            "the in-memory compact context must be cleared"
        );
    }
    assert_eq!(
        harness.db_message_ids().await,
        vec!["u1".to_string(), "a1".to_string(), "u2-new".to_string()]
    );
}

/// The edited message may be older than the in-memory cache window
/// (`MAX_CACHED_MESSAGES`): the edit path reads the transcript from the
/// database, so it still finds and removes the full range.
#[tokio::test]
async fn edit_finds_messages_older_than_the_in_memory_cache_window() {
    let _guard = TEST_GUARD.lock().await;
    let sid = format!("edit-old-{}", uuid::Uuid::new_v4());
    let harness = Harness::new(&sid, SessionStatus::Idle).await;

    // 1200 messages; even indexes are user messages, so `m-0100` is one.
    let total = 1200usize;
    let seeded: Vec<Message> = (0..total)
        .map(|index| {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            build_message(
                &sid,
                &format!("m-{index:04}"),
                role,
                1000 + i64::try_from(index).expect("index fits") * 10,
            )
        })
        .collect();
    harness.seed_db_messages(seeded.clone()).await;
    // The in-memory cache only holds the newest 500 rows, like a live
    // session whose older messages were trimmed from the cache.
    harness
        .seed_cache_messages(seeded[total - 500..].to_vec())
        .await;

    let plan = harness
        .manager
        .edit_user_message(
            sid.clone(),
            "m-0100".to_string(),
            build_message(&sid, "m-0100-new", "user", 999_999),
        )
        .await
        .expect("editing an old user message succeeds");
    assert_eq!(plan.edited_message_id, "m-0100");
    assert_eq!(plan.deleted_message_ids.len(), total - 100);

    // 100 earlier messages survive; the rest plus the re-added message form
    // the final 101-row transcript.
    let db_ids = harness.db_message_ids().await;
    assert_eq!(db_ids.len(), 101, "unexpected transcript length");
    assert_eq!(db_ids[0], "m-0000");
    assert_eq!(db_ids[99], "m-0099");
    assert_eq!(db_ids[100], "m-0100-new");
    // #3754 G1.2: the in-memory cache is repopulated from the surviving
    // prefix of the transcript, so the rerun keeps the earlier context
    // instead of starting from an emptied cache.
    let expected_cache_ids: Vec<String> = (0..100)
        .map(|index| format!("m-{index:04}"))
        .chain(std::iter::once("m-0100-new".to_string()))
        .collect();
    assert_eq!(
        harness.in_memory_message_ids().await,
        expected_cache_ids,
        "the rerun cache must hold the surviving prefix plus the edited message"
    );
    assert_eq!(
        harness.in_memory_status().await,
        SessionStatus::Queued,
        "the rerun must start from the edited point"
    );
}
