// Scheduler isolation and write-back merge/fork tests (#3439).
use super::harness::*;

// ── #2857: headless runs never start the scheduler ─────────────────────────

#[tokio::test]
async fn headless_run_never_starts_the_scheduler() {
    // The scheduler belongs to the GUI backend (#2857): a headless run must
    // never fire scheduled tasks, even when the profile carries a due
    // GLOBAL task whose assistant exists and whose cron window is open.
    let shared_dir = TempDir::new().unwrap();
    let workspace_dir = TempDir::new().unwrap();
    let shared_db_path = shared_dir.path().join("shared_profile.db");

    let shared_db = init_ephemeral_database(&shared_db_path).await.unwrap();
    let shared_assistants = SqliteAssistantRepository::new(shared_db.clone());
    shared_assistants
        .create_assistant(
            "asst-scheduler".to_string(),
            "Scheduler Assistant".to_string(),
            json!({
                "name": "Scheduler Assistant",
                "systemPrompt": "You keep the schedule."
            })
            .to_string(),
        )
        .await
        .unwrap();

    let due_at = chrono::Utc::now().timestamp_millis() - 60_000;
    let shared_tasks = SqliteScheduledTaskRepository::new(shared_db.clone());
    shared_tasks
        .create_scheduled_task(CreateScheduledTaskParams {
            id: "task-headless-guard".to_string(),
            name: "Headless guard".to_string(),
            task_category: TASK_CATEGORY_GLOBAL.to_string(),
            cron_expression: Some("0 * * * *".to_string()),
            schedule_timezone: "local".to_string(),
            assistant_id: "asst-scheduler".to_string(),
            message: "fire only if a scheduler is running".to_string(),
            execution_mode: ExecutionMode::Normal,
            created_by_session_id: None,
            session_id: None,
            workspace_override: None,
            reset_planning_state: false,
            next_run_at: Some(due_at),
        })
        .await
        .unwrap();

    let args = default_headless_args("guard prompt", workspace_dir.path());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&shared_db_path), &args)
        .await
        .expect("bootstrap ephemeral headless runtime");

    // Any scheduler in this process would run its immediate startup check
    // and fire the due task well inside this window.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let guarded = shared_tasks
        .get_scheduled_task("task-headless-guard")
        .await
        .unwrap()
        .expect("the task must stay in the shared profile DB");
    assert_eq!(
        guarded.last_run_at, None,
        "a headless run must never execute scheduled tasks"
    );
    assert_eq!(
        guarded.next_run_at,
        Some(due_at),
        "a headless run must not rewrite the schedule"
    );
    assert_eq!(
        guarded.run_claim_run, None,
        "a headless run must not claim tasks for execution"
    );

    let ephemeral_tasks = SqliteScheduledTaskRepository::new(runtime.db.clone())
        .list_scheduled_tasks(None)
        .await
        .unwrap();
    assert!(
        ephemeral_tasks.is_empty(),
        "the ephemeral runtime must not carry profile tasks"
    );
}

// ---------------------------------------------------------------------------
// S8 (#2860): write-back of run history into the profile database.
//
// These drive `write_back_run` directly on a bootstrapped runtime: rows in
// the ephemeral snapshot are exactly what the driver would have persisted, so
// they are the write-back's input.
// ---------------------------------------------------------------------------

fn seed_ownership(db_path: &std::path::Path, session_id: &str, heartbeat_at: i64) {
    let conn = rusqlite::Connection::open(db_path).unwrap();
    conn.execute(
        "INSERT INTO session_ownership (session_id, owner_run, owner_pid, owner_started_marker, heartbeat_at) \
         VALUES (?1, 'gui-run', 1, 0, ?2)",
        rusqlite::params![session_id, heartbeat_at],
    )
    .unwrap();
}

#[tokio::test]
async fn write_back_fresh_run_inserts_exactly_one_new_session() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let args = default_headless_args("fresh run", workspace.path());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("fresh bootstrap");
    assert!(!runtime.resumed);
    insert_session_messages(
        &runtime.env.db_path,
        &runtime.session_id,
        &[("f-m-1", 900), ("f-m-2", 901)],
    );

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.session_id, runtime.session_id);
    assert!(outcome.session_id.starts_with("headless-"));
    assert_eq!(outcome.forked_from, None);

    // The two seeded sessions plus exactly one new headless session (#2860).
    assert_eq!(count_rows(&src, "sessions"), 3);
    assert_eq!(
        query_i64(
            &src,
            "SELECT COUNT(*) FROM sessions WHERE forked_from IS NOT NULL"
        ),
        0
    );
    // Only the run's two messages were added; seeded history is untouched.
    assert_eq!(count_rows(&src, "messages"), 5);
    let run_messages = query_strings(
        &src,
        &format!(
            "SELECT id FROM messages WHERE session_id = '{}' ORDER BY created_at",
            runtime.session_id
        ),
    );
    assert_eq!(run_messages, vec!["f-m-1".to_string(), "f-m-2".to_string()]);

    drop(runtime);
}

#[tokio::test]
async fn write_back_session_run_merges_into_original_session() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");
    assert!(runtime.resumed);
    insert_session_messages(&runtime.env.db_path, "s-cont", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.session_id, "s-cont");
    assert_eq!(outcome.forked_from, None);

    // Merge: no new session, the run's message appended to the original.
    assert_eq!(count_rows(&src, "sessions"), 2);
    assert_eq!(count_rows(&src, "messages"), 4);
    assert_eq!(
        query_strings(
            &src,
            "SELECT id FROM messages WHERE session_id = 's-cont' ORDER BY created_at"
        ),
        vec!["m-1".to_string(), "m-2".to_string(), "m-3".to_string()]
    );
    // The merge surfaced the run in the session list.
    assert!(query_i64(&src, "SELECT updated_at FROM sessions WHERE id = 's-cont'") > 100);

    drop(runtime);
}

#[tokio::test]
async fn write_back_session_run_forks_when_profile_changed_after_snapshot() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    // The GUI appended its own message after the snapshot was taken.
    insert_session_messages(&src, "s-cont", &[("m-9", 800)]);
    insert_session_messages(&runtime.env.db_path, "s-cont", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.forked_from.as_deref(), Some("s-cont"));
    assert_ne!(outcome.session_id, "s-cont");
    assert!(outcome.session_id.starts_with("headless-"));

    assert_eq!(count_rows(&src, "sessions"), 3);
    assert_eq!(
        query_strings(
            &src,
            &format!(
                "SELECT forked_from FROM sessions WHERE id = '{}'",
                outcome.session_id
            )
        ),
        vec!["s-cont".to_string()]
    );
    // The fork carries the run's full history (fresh message ids); the GUI's
    // own rows keep theirs.
    assert_eq!(
        query_i64(
            &src,
            &format!(
                "SELECT COUNT(*) FROM messages WHERE session_id = '{}'",
                outcome.session_id
            )
        ),
        3
    );
    assert_eq!(
        query_strings(
            &src,
            "SELECT id FROM messages WHERE session_id = 's-cont' ORDER BY created_at"
        ),
        vec!["m-1".to_string(), "m-2".to_string(), "m-9".to_string()]
    );

    drop(runtime);
}

// ---------------------------------------------------------------------------
// #2878 repro: the GUI edits an existing message in place after the headless
// snapshot. Message count and newest id stay equal, so the old count+newest-id
// fork base could not see the change and merged. The `sessions.version`
// counter bumped by the message triggers does: the run must fork and the
// original must keep the GUI edit.
// ---------------------------------------------------------------------------

async fn edit_then_write_back(edited_id: &str) -> (String, Option<String>, String) {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await; // s-cont: m-1, m-2

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    // GUI (not holding a live ownership row) rewrites an existing message.
    rusqlite::Connection::open(&src)
        .unwrap()
        .execute(
            "UPDATE messages SET content = '[{\"type\":\"text\",\"text\":\"GUI EDIT\"}]', updated_at = 999 WHERE id = ?1",
            rusqlite::params![edited_id],
        )
        .unwrap();
    insert_session_messages(&runtime.env.db_path, "s-cont", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();
    let content = query_strings(
        &src,
        &format!("SELECT content FROM messages WHERE id = '{edited_id}'"),
    )
    .remove(0);
    drop(runtime);
    (outcome.session_id, outcome.forked_from, content)
}

#[tokio::test]
async fn write_back_session_run_forks_when_older_message_edited_in_place() {
    let (session_id, forked_from, content) = edit_then_write_back("m-1").await;
    assert_eq!(
        forked_from.as_deref(),
        Some("s-cont"),
        "merged into s-cont (session_id={session_id}) although m-1 changed after the snapshot"
    );
    assert_eq!(
        content, "[{\"type\":\"text\",\"text\":\"GUI EDIT\"}]",
        "the fork must leave the GUI's edit of the original untouched"
    );
}

#[tokio::test]
async fn write_back_session_run_forks_when_newest_message_edited_in_place() {
    let (session_id, forked_from, content) = edit_then_write_back("m-2").await;
    assert_eq!(
        forked_from.as_deref(),
        Some("s-cont"),
        "merged into s-cont (session_id={session_id}) although m-2 changed after the snapshot"
    );
    assert_eq!(
        content, "[{\"type\":\"text\",\"text\":\"GUI EDIT\"}]",
        "the fork must leave the GUI's edit of the original untouched"
    );
}

/// #2878 G1.2: a profile database that predates the migration has neither
/// the `version` column nor the triggers. The write-back must install both,
/// and the counter must be live immediately: a raw in-place `UPDATE` on the
/// profile bumps `sessions.version`.
#[tokio::test]
async fn write_back_installs_legacy_schema_keeps_version_live() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    // Simulate a profile that predates m20261117_000053: drop the triggers
    // first (they reference the column), then the column itself, and un-apply
    // the migration so the ephemeral copy re-runs it like a real legacy
    // profile's first start would.
    {
        let conn = rusqlite::Connection::open(&src).unwrap();
        conn.execute_batch(
            "DROP TRIGGER messages_session_version_ai;
             DROP TRIGGER messages_session_version_au;
             DROP TRIGGER messages_session_version_ad;
             ALTER TABLE sessions DROP COLUMN version;
             DELETE FROM seaql_migrations WHERE version = 'm20261117_000053_add_version_to_sessions';",
        )
        .unwrap();
    }

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session from legacy profile");
    insert_session_messages(&runtime.env.db_path, "s-cont", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();

    // Column and triggers are now installed on the profile.
    assert_eq!(
        query_i64(
            &src,
            "SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = 'version'"
        ),
        1,
        "write-back must add the version column to a legacy profile"
    );
    assert_eq!(
        query_i64(
            &src,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger' \
             AND name LIKE 'messages_session_version_%'"
        ),
        3,
        "write-back must install the three version triggers"
    );

    // The counter is live: a raw in-place edit bumps it. (Both the profile's
    // re-added column and the ephemeral snapshot re-anchor at version 0, and
    // nothing changed on the profile after the snapshot, so the run merges —
    // the legacy install path must not force a spurious fork.)
    assert_eq!(outcome.session_id, "s-cont");
    assert_eq!(outcome.forked_from, None);
    let before = query_i64(&src, "SELECT version FROM sessions WHERE id = 's-cont'");
    rusqlite::Connection::open(&src)
        .unwrap()
        .execute("UPDATE messages SET updated_at = 1000 WHERE id = 'm-1'", [])
        .unwrap();
    assert_eq!(
        query_i64(&src, "SELECT version FROM sessions WHERE id = 's-cont'"),
        before + 1,
        "the installed triggers must bump the counter immediately"
    );

    drop(runtime);
}

#[tokio::test]
async fn write_back_session_run_forks_while_gui_owns_the_session() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    seed_ownership(&src, "s-cont", chrono::Utc::now().timestamp_millis());

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.forked_from.as_deref(), Some("s-cont"));
    assert_eq!(count_rows(&src, "sessions"), 3);

    drop(runtime);
}

#[tokio::test]
async fn write_back_merges_despite_a_stale_ownership_row() {
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-cont".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    // A dead GUI (lapsed heartbeat) must not block the merge.
    seed_ownership(
        &src,
        "s-cont",
        chrono::Utc::now().timestamp_millis() - 60_000,
    );
    insert_session_messages(&runtime.env.db_path, "s-cont", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.session_id, "s-cont");
    assert_eq!(outcome.forked_from, None);
    assert_eq!(count_rows(&src, "sessions"), 2);

    drop(runtime);
}

// ── #3769 item 4: the Docker write-back fork ─────────────────────────────

#[tokio::test]
async fn write_back_docker_fork_gets_its_own_container_name() {
    // A fork of a Docker session must not inherit the source container
    // name: the GUI fork gives `libragent-session-<new_id>`, and the
    // write-back fork must do the same. The source container belongs to
    // the original session and keeps its name.
    let src_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let src = src_dir.path().join("profile.db");
    seed_docker_continuable_session(&src, workspace.path()).await;

    let mut args = default_headless_args("continue", workspace.path());
    args.session = Some("s-docker".to_string());
    let runtime = EphemeralHeadlessRuntime::bootstrap(Some(&src), &args)
        .await
        .expect("bootstrap --session");

    // The GUI appended its own message after the snapshot was taken, so
    // the run must fork.
    insert_session_messages(&src, "s-docker", &[("m-9", 800)]);
    insert_session_messages(&runtime.env.db_path, "s-docker", &[("m-3", 900)]);

    let outcome = write_back_run(&runtime).unwrap();
    assert_eq!(outcome.forked_from.as_deref(), Some("s-docker"));
    let fork_id = outcome.session_id;
    assert_ne!(fork_id, "s-docker");

    assert_eq!(
        query_strings(
            &src,
            &format!("SELECT docker_container_name FROM sessions WHERE id = '{fork_id}'")
        ),
        vec![format!("libragent-session-{fork_id}")]
    );
    assert_eq!(
        query_strings(
            &src,
            "SELECT docker_container_name FROM sessions WHERE id = 's-docker'"
        ),
        vec!["libragent-session-s-docker".to_string()]
    );

    drop(runtime);
}
