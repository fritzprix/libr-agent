// Snapshot scrubbing and session continuation tests (#3439).
use super::harness::*;

#[tokio::test]
async fn snapshot_scrubs_session_rows_from_raw_pages_not_just_rows() {
    // A `DELETE` leaves the freed pages in the file, so a copied profile
    // session's text would remain recoverable from the snapshot's raw bytes.
    // The snapshot must `VACUUM` after stripping so the sentinel is gone
    // physically, not just logically.
    let shared_dir = TempDir::new().unwrap();
    let workspace_dir = TempDir::new().unwrap();
    let shared_db_path = shared_dir.path().join("sentinel_profile.db");

    let shared_db = init_ephemeral_database(&shared_db_path).await.unwrap();
    let shared_sessions = SqliteSessionRepository::new(shared_db.clone());

    let sentinel = "SENTINEL-SESSION-9f3a7c2e-REDACT-ME";
    let session = SessionMetadata {
        id: "gui-sentinel-1".to_string(),
        name: Some(sentinel.to_string()),
        status: SessionStatus::Idle,
        model: "gpt-4o".to_string(),
        provider: "openai".to_string(),
        assistant_id: None,
        parent_session_id: None,
        lineage_id: Some("gui-sentinel-1".to_string()),
        depth: Some(0),
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        created_at: 100,
        updated_at: 100,
        last_viewed_at: None,
        last_attention_at: None,
        last_attention_reason: None,
        last_message_at: None,
        is_bookmarked: false,
        execution_mode: ExecutionMode::Normal,
        workspace_override: None,
        workspace_isolation: WorkspaceIsolationMode::Host,
        docker_config: None,
        docker_container_name: None,
        docker_host_workspace_path: None,
        status_reason: None,
        forked_from: None,
        tool_config_override: None,
    };
    shared_sessions.upsert_session(&session).await.unwrap();
    drop(shared_db);

    let args = default_headless_args("unused", workspace_dir.path());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&shared_db_path), &args)
        .await
        .unwrap();
    let snapshot_path = runtime.env.db_path.clone();

    // No row-level access: read the raw snapshot bytes and require the
    // sentinel name to be physically absent.
    let raw = std::fs::read(&snapshot_path).expect("snapshot file must exist");
    let raw_text = String::from_utf8_lossy(&raw);
    assert!(
        !raw_text.contains(sentinel),
        "ephemeral snapshot must physically scrub stripped profile session rows (VACUUM after DELETE)"
    );

    // Sanity: the snapshot itself is still usable and only holds the
    // bootstrap's own ephemeral session.
    let sessions = runtime.session_repo.get_all_sessions().await.unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, runtime.session_id);

    drop(runtime);
}

#[tokio::test]
async fn snapshot_keep_session_retains_only_that_sessions_rows() {
    let src_dir = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    let workspace = TempDir::new().unwrap();
    seed_continuable_session(&src, workspace.path()).await;

    let dst = src_dir.path().join("snapshot.db");
    tauri_mcp_agent_lib::headless::ephemeral_db::snapshot_sqlite_db_stripping_sessions(
        &src,
        &dst,
        Some("s-cont"),
    )
    .unwrap();

    assert_eq!(count_rows(&dst, "sessions"), 1);
    assert_eq!(count_rows(&dst, "messages"), 2);
    // The continued session keeps its compact context and planning state;
    // the other session's rows in the same tables are stripped (#2859 G1.1).
    for table in [
        "compact_contexts",
        "planning_todos",
        "planning_goals",
        "planning_scratchpad",
    ] {
        assert_eq!(
            count_rows(&dst, table),
            1,
            "kept session's {table} row survives"
        );
    }
    // pending_queue belongs to a run that no longer exists: always emptied.
    assert_eq!(count_rows(&dst, "pending_queue"), 0);
    // The source is opened read-only: continuation must not touch it.
    assert_eq!(count_rows(&src, "sessions"), 2);
    assert_eq!(count_rows(&src, "messages"), 3);
}

#[tokio::test]
async fn bootstrap_session_continuation_keeps_identity_and_fork_base() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue the work", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    assert_eq!(runtime.session_id, "s-cont");
    assert!(runtime.resumed);
    assert_eq!(
        runtime.fork_base,
        tauri_mcp_agent_lib::headless::SessionForkBase {
            session_id: "s-cont".to_string(),
            // Two raw inserts through the seed connection; the
            // messages_session_version_* triggers bumped the counter (#2878).
            version: 2,
        }
    );

    // The continued session keeps its own configuration and metadata; the run
    // executes under the session's workspace, not the invocation cwd.
    let meta = runtime
        .session_repo
        .get_session("s-cont")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.name.as_deref(), Some("Titled"));
    assert_eq!(meta.created_at, 100);
    assert_eq!(runtime.resolved.model, "gpt-4o");
    assert_eq!(runtime.resolved.provider, "openai");
    assert_eq!(
        runtime.resolved.workspace_path,
        workspace.path().canonicalize().unwrap()
    );

    // The snapshot holds only this session's two history rows (plus nothing
    // of the other session), and the source profile DB is untouched.
    let snapshot_rows = count_rows(&runtime.env.db_path, "messages");
    assert_eq!(snapshot_rows, 2);
    assert_eq!(count_rows(&src, "messages"), 3);

    drop(runtime);
}

#[tokio::test]
async fn bootstrap_session_cli_flags_override_the_sessions_own_config() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    args.model = Some("flag-model".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session with --model");

    // `--model` wins; the un-flagged provider falls back to the session's own.
    assert_eq!(runtime.resolved.model, "flag-model");
    assert_eq!(runtime.resolved.provider, "openai");

    drop(runtime);
}

#[tokio::test]
async fn bootstrap_unknown_session_id_fails_with_clear_error() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("no-such-session".to_string());
    let err = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .err()
        .expect("unknown --session id must fail");
    assert!(err.contains("Session not found: no-such-session"), "{err}");

    // Failure happens after the read-only snapshot: the profile is intact.
    assert_eq!(count_rows(&src, "sessions"), 2);
}
