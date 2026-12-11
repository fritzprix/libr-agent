use crate::common;

use migration::MigratorTrait;
use sea_orm::sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use tauri_mcp_agent_lib::agent::concurrency::{
    ConcurrencyGate, DEFAULT_MAX_ACTIVE_AGENTS, DEFAULT_MAX_ACTIVE_PROCESSES,
    DEFAULT_MAX_SUSPENDED_AGENTS, DEFAULT_MAX_SUSPENDED_PROCESSES,
};
use tauri_mcp_agent_lib::agent::context::registry::ContextRegistry;
use tauri_mcp_agent_lib::agent::events::{AgentEvent, AgentEventDispatcher};
use tauri_mcp_agent_lib::agent::llm::types::{CompactRequest, CompactStateEvent};
use tauri_mcp_agent_lib::agent::session_bus::SessionBus;
use tauri_mcp_agent_lib::agent::session_manager::{
    dump_partial_compaction_output_if_any, dump_raw_compaction_output_if_needed,
    get_compact_context, handle_compact_response, CompactResponseParams, CompactStreamMeta,
    CompactSummaryClampResult,
};
use tauri_mcp_agent_lib::agent::state::{AgentSession, CompactionKind};
use tauri_mcp_agent_lib::agent::ExecutionMode;
use tauri_mcp_agent_lib::repositories::{
    SessionMetadata, SessionRepository, SessionStatus, SqliteCompactContextRepository,
    SqliteSessionRepository, SqliteSettingsRepository,
};
use tauri_mcp_agent_lib::services::workspace_service::WorkspaceService;
use tauri_mcp_agent_lib::utils::sqlite::format_sqlite_url;
use tauri_mcp_agent_lib::{
    init_concurrency_gate, init_session_bus, set_compact_context_repository,
    set_session_repository, set_settings_repository,
};
use tempfile::TempDir;
use tokio::sync::{Mutex, MutexGuard, OnceCell, RwLock};

struct TestContext {
    _temp_dir: TempDir,
    db: sea_orm::DatabaseConnection,
}

static TEST_CONTEXT: OnceCell<TestContext> = OnceCell::const_new();
static TEST_MUTEX: Mutex<()> = Mutex::const_new(());

async fn test_db() -> sea_orm::DatabaseConnection {
    TEST_CONTEXT
        .get_or_init(|| async {
            common::register_sqlite_vec();
            let temp_dir = tempfile::tempdir().expect("temp dir should be created");
            let db_path = temp_dir.path().join("compaction-raw-dump-tests.db");
            let url = format_sqlite_url(&db_path.to_string_lossy());
            let options = SqliteConnectOptions::from_str(&url)
                .expect("sqlite url should be valid")
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(1)
                .connect_with(options)
                .await
                .expect("sqlite pool should connect");
            let db = sea_orm::SqlxSqliteConnector::from_sqlx_sqlite_pool(pool);
            tauri_mcp_agent_lib::migration::Migrator::up(&db, None)
                .await
                .expect("migrations should run");
            set_session_repository(SqliteSessionRepository::new(db.clone()));
            TestContext {
                _temp_dir: temp_dir,
                db,
            }
        })
        .await
        .db
        .clone()
}

fn make_session(session_id: &str, workspace_override: Option<String>) -> SessionMetadata {
    SessionMetadata {
        id: session_id.to_string(),
        name: Some("Test Session".to_string()),
        status: SessionStatus::Idle,
        model: "gpt-4.1".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: None,
        depth: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 1,
        updated_at: 1,
        last_viewed_at: None,
        last_message_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override,
        workspace_isolation:
            tauri_mcp_agent_lib::models::workspace_isolation::WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
    }
}

async fn test_guard() -> MutexGuard<'static, ()> {
    TEST_MUTEX.lock().await
}

fn clamp_result(was_clamped: bool) -> CompactSummaryClampResult {
    CompactSummaryClampResult {
        summary: "clamped".to_string(),
        hard_limit_tokens: 100,
        estimated_tokens: 100,
        original_estimated_tokens: if was_clamped { 900 } else { 100 },
        was_clamped,
    }
}

async fn session_with_workspace(session_id: &str) -> TempDir {
    let db = test_db().await;
    let repo = SqliteSessionRepository::new(db);
    let workspace = tempfile::tempdir().expect("workspace dir should be created");
    repo.upsert_session(&make_session(session_id, None))
        .await
        .expect("session should be persisted");
    WorkspaceService::set_override(session_id, workspace.path().to_string_lossy().to_string())
        .await
        .expect("workspace override should be set");
    workspace
}

fn raw_files(workspace: &TempDir) -> Vec<std::path::PathBuf> {
    let dir = workspace.path().join(".libragent/tool-results/compaction");
    match std::fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("raw-"))
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[tokio::test]
async fn clamped_summary_writes_raw_output_file() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-clamp-session";
    let workspace = session_with_workspace(session_id).await;

    let path = dump_raw_compaction_output_if_needed(
        session_id,
        "msg-1",
        "RAW <verbatim> output",
        &clamp_result(true),
        &Ok(()),
        1,
        "gpt-4.1",
        None,
    )
    .await
    .expect("clamp should write a raw dump");

    assert!(path.starts_with(".libragent/tool-results/compaction/raw-"));
    let files = raw_files(&workspace);
    assert_eq!(files.len(), 1);
    let content = std::fs::read_to_string(&files[0]).unwrap();
    assert!(content.contains("- Reason: clamped to hard limit"));
    assert!(content.contains("- model: gpt-4.1"));
    assert!(content.contains("- Raw estimated tokens: 900"));
    assert!(content.ends_with("RAW <verbatim> output\n"));
}

#[tokio::test]
async fn validation_failure_writes_raw_output_file_with_error() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-validation-session";
    let workspace = session_with_workspace(session_id).await;

    let path = dump_raw_compaction_output_if_needed(
        session_id,
        "msg-2",
        "<tool_call>bad",
        &clamp_result(false),
        &Err("Compaction summary contained tool-call markup".to_string()),
        2,
        "gpt-4.1",
        None,
    )
    .await
    .expect("validation failure should write a raw dump");

    assert!(path.contains("/raw-"));
    let files = raw_files(&workspace);
    assert_eq!(files.len(), 1);
    let content = std::fs::read_to_string(&files[0]).unwrap();
    assert!(content.contains("validation failed: Compaction summary contained tool-call markup"));
    assert!(content.contains("- Summary retries used: 2"));
    assert!(content.ends_with("<tool_call>bad\n"));
}

#[tokio::test]
async fn clean_unclamped_summary_writes_nothing() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-clean-session";
    let workspace = session_with_workspace(session_id).await;

    let path = dump_raw_compaction_output_if_needed(
        session_id,
        "msg-3",
        "a perfectly fine summary",
        &clamp_result(false),
        &Ok(()),
        0,
        "gpt-4.1",
        None,
    )
    .await;

    assert!(path.is_none());
    assert!(raw_files(&workspace).is_empty());
}

#[tokio::test]
async fn partial_stream_output_writes_raw_file_with_na_limits() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-partial-session";
    let workspace = session_with_workspace(session_id).await;

    let path = dump_partial_compaction_output_if_any(
        session_id,
        "msg-5",
        "half a sum",
        "stream dropped",
        1,
        "gpt-4.1",
    )
    .await
    .expect("partial output should be dumped");

    assert!(path.contains("/raw-"));
    let files = raw_files(&workspace);
    assert_eq!(files.len(), 1);
    let content = std::fs::read_to_string(&files[0]).unwrap();
    assert!(content.contains("- Reason: stream error or abort: stream dropped"));
    assert!(content.contains("- Clamped estimated tokens: n/a"));
    assert!(content.contains("- Hard limit tokens: n/a"));
    assert!(content.ends_with("half a sum\n"));
}

#[tokio::test]
async fn empty_partial_stream_output_writes_nothing() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-empty-partial-session";
    let workspace = session_with_workspace(session_id).await;

    let path =
        dump_partial_compaction_output_if_any(session_id, "msg-6", "  \n", "boom", 0, "gpt-4.1")
            .await;

    assert!(path.is_none());
    assert!(raw_files(&workspace).is_empty());
}

#[tokio::test]
async fn provider_output_cap_writes_raw_output_with_stream_meta() {
    let _guard = test_guard().await;
    let session_id = "raw-dump-length-session";
    let workspace = session_with_workspace(session_id).await;
    let meta = CompactStreamMeta {
        finish_reason: Some("length".to_string()),
        prompt_tokens: Some(1200),
        completion_tokens: Some(4096),
        total_tokens: Some(5296),
        cached_prompt_tokens: None,
    };

    dump_raw_compaction_output_if_needed(
        session_id,
        "msg-4",
        "summary cut off mid-sent",
        &clamp_result(false),
        &Ok(()),
        0,
        "gpt-4.1",
        Some(&meta),
    )
    .await
    .expect("finish_reason=length should write a raw dump");

    let files = raw_files(&workspace);
    assert_eq!(files.len(), 1);
    let content = std::fs::read_to_string(&files[0]).unwrap();
    assert!(content.contains("provider output cap reached"));
    assert!(content.contains("- finish_reason: length"));
    assert!(content.contains("- usage: prompt=1200, completion=4096, total=5296"));
}

struct NoopDispatcher;

impl AgentEventDispatcher for NoopDispatcher {
    fn emit_agent_event(&self, _event: AgentEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_compact_state(&self, _event: CompactStateEvent) -> Result<(), String> {
        Ok(())
    }

    fn emit_completion_cancel(
        &self,
        _request: tauri_mcp_agent_lib::agent::llm::types::CompletionCancelRequest,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// #3375: a non-empty summary cut at the provider output cap is never stored
/// and the same request is not re-sent; the deterministic hard fallback is
/// stored instead and the session continues via resume.
#[tokio::test]
async fn output_cap_summary_is_rejected_and_hard_fallback_is_stored() {
    let _guard = test_guard().await;
    init_session_bus(SessionBus::new());
    init_concurrency_gate(ConcurrencyGate::new(
        DEFAULT_MAX_ACTIVE_AGENTS,
        DEFAULT_MAX_SUSPENDED_AGENTS,
        DEFAULT_MAX_ACTIVE_PROCESSES,
        DEFAULT_MAX_SUSPENDED_PROCESSES,
    ));
    let session_id = "compact-output-cap-reject";
    let workspace = session_with_workspace(session_id).await;
    let db = test_db().await;
    set_compact_context_repository(SqliteCompactContextRepository::new(db.clone()));
    set_settings_repository(SqliteSettingsRepository::new(db.clone()));

    let agent_session = AgentSession::new(
        make_session(session_id, None),
        Arc::new(ContextRegistry::new()),
        None,
    );
    agent_session
        .compaction
        .try_begin(
            CompactionKind::Preflight,
            Some("tail-cap-3375".to_string()),
            1_000,
        )
        .await;
    let to_id = "boundary-cap-3375";
    agent_session
        .compaction
        .set_current_request(CompactRequest {
            session_id: session_id.to_string(),
            session_name: "Test Session".to_string(),
            messages: Vec::new(),
            to_id: to_id.to_string(),
            compacted_delta_count: 5,
            parent_request: None,
            resume_completion_after_compact: true,
        })
        .await;
    let active_sessions = Arc::new(RwLock::new(HashMap::from([(
        session_id.to_string(),
        agent_session,
    )])));

    let dispatcher: Arc<dyn AgentEventDispatcher> = Arc::new(NoopDispatcher);
    let session_repo: Arc<dyn SessionRepository> =
        Arc::new(SqliteSessionRepository::new(db.clone()));
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let session_workspace_manager = Arc::new(
        tauri_mcp_agent_lib::session::SessionManager::new_with_base_dir(
            temp_dir.path().join("session-root"),
        )
        .expect("session manager"),
    );
    let proxy_manager = Arc::new(tauri_mcp_agent_lib::mcp::MCPServiceProxyManager::new(
        Arc::new(db),
        session_workspace_manager,
    ));

    // A plausible-looking summary the provider cut mid-sentence at its cap.
    let cut_summary = "This summary was produced by the provider and was cut mid-sentence when the output cap was reached (CUT-MARKER-3375). It looks like a real summary, but its tail is missing and it must never be stored as the session's compact context.".to_string();
    let outcome = handle_compact_response(CompactResponseParams {
        active_sessions: &active_sessions,
        event_dispatcher: &dispatcher,
        session_repo: &session_repo,
        proxy_manager: &proxy_manager,
        session_id,
        to_id: to_id.to_string(),
        compacted_delta_count: 5,
        summary: cut_summary,
        stream_meta: Some(CompactStreamMeta {
            finish_reason: Some("length".to_string()),
            prompt_tokens: Some(255738),
            completion_tokens: Some(6405),
            total_tokens: Some(262143),
            cached_prompt_tokens: None,
        }),
    })
    .await
    .expect("output-cap compaction must end with a stored hard fallback, not an error");
    assert!(!outcome.retried, "the same request must not be re-sent");

    // The cut summary is never stored; the hard fallback is stored instead.
    let record = get_compact_context(&active_sessions, session_id)
        .await
        .expect("compact context lookup should succeed")
        .expect("the hard fallback must store a compact context");
    assert!(
        !record.summary.contains("CUT-MARKER-3375"),
        "the cut summary must not be stored"
    );
    assert!(
        record.summary.contains("output cap"),
        "the fallback should report the output-cap reason, got: {}",
        record.summary
    );
    assert_eq!(record.to_id, to_id);
    assert_eq!(
        active_sessions
            .read()
            .await
            .get(session_id)
            .expect("session should exist")
            .compaction
            .summary_retry_count()
            .await,
        0,
        "the retry ladder must not be touched for an output-cap error"
    );

    // The hard fallback artifact and the raw dump land in the session workspace.
    let compaction_dir = workspace.path().join(".libragent/tool-results/compaction");
    let names: Vec<String> = std::fs::read_dir(&compaction_dir)
        .expect("compaction artifact directory should exist")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names.iter().any(|name| name.starts_with("fallback-")),
        "expected a hard fallback artifact, found: {names:?}"
    );
    assert!(
        names.iter().any(|name| name.starts_with("raw-")),
        "expected a raw output dump, found: {names:?}"
    );
}
