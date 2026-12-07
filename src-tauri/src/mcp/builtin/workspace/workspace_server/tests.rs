use super::WorkspaceServer;
use crate::mcp::builtin::workspace::{persistent_shell, terminal_manager};
use std::path::Path;
use std::sync::Arc;

#[tokio::test]
async fn kill_session_processes_marks_only_owned_processes_and_retains_output() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let session_id = "cancel-session";
    let other_session_id = "other-session";
    let session_manager = Arc::new(
        crate::session::SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
            .expect("session manager"),
    );
    let server = WorkspaceServer::new(session_id.to_string(), session_manager);

    let retained_output = temp_dir.path().join("cancel-session").join("stdout.log");
    std::fs::create_dir_all(retained_output.parent().expect("output parent"))
        .expect("output directory");
    std::fs::write(&retained_output, "partial output").expect("output file");

    let process_entry =
        |id: &str, owner: &str, stdout_path: &Path| terminal_manager::ProcessEntry {
            id: id.to_string(),
            name: None,
            session_id: owner.to_string(),
            command: "long-running-command".to_string(),
            status: terminal_manager::ProcessStatus::Running,
            pid: None,
            exit_code: None,
            started_at: chrono::Utc::now(),
            finished_at: None,
            stdout_path: stdout_path.to_string_lossy().to_string(),
            stderr_path: stdout_path.to_string_lossy().to_string(),
            stdout_size: 0,
            stderr_size: 0,
            last_poll_at: None,
            poll_count: 0,
            poll_tracker: crate::agent::poll_tracker::PollTracker::default(),
            first_running_poll_at: None,
        };

    let other_output = temp_dir.path().join("other").join("stdout.log");
    {
        let mut registry = server.process_registry.write().await;
        registry.entries.insert(
            "owned-process".to_string(),
            process_entry("owned-process", session_id, &retained_output),
        );
        let mut starting_process = process_entry("owned-starting", session_id, &retained_output);
        starting_process.status = terminal_manager::ProcessStatus::Starting;
        registry
            .entries
            .insert("owned-starting".to_string(), starting_process);
        registry.entries.insert(
            "foreign-process".to_string(),
            process_entry("foreign-process", other_session_id, &other_output),
        );
    }
    assert_eq!(
        server
            .kill_session_processes(session_id)
            .await
            .expect("cancel resources"),
        2
    );

    let registry = server.process_registry.read().await;
    let owned = registry
        .entries
        .get("owned-process")
        .expect("owned process");
    assert_eq!(owned.status, terminal_manager::ProcessStatus::Killed);
    assert!(owned.finished_at.is_some());
    assert_eq!(
        registry
            .entries
            .get("owned-starting")
            .expect("starting process")
            .status,
        terminal_manager::ProcessStatus::Killed
    );
    assert_eq!(
        registry
            .entries
            .get("foreign-process")
            .expect("foreign process")
            .status,
        terminal_manager::ProcessStatus::Running
    );
    drop(registry);

    assert!(retained_output.exists());
}

/// Issue #2633: once the owning session is force-terminated, the persistent
/// shell manager must refuse to create a new shell (late dispatch guard).
#[tokio::test]
async fn terminated_session_refuses_new_persistent_shell() {
    let _guard = crate::state::lock_test_global_state().await;
    crate::state::reset_state();

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let workspace_path = temp_dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_path).expect("workspace directory");

    let terminated = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let manager =
        persistent_shell::PersistentShellManager::new().with_terminated_flag(terminated.clone());

    // `terminate_session_resources` marks the flag before killing resources.
    terminated.store(true, std::sync::atomic::Ordering::SeqCst);

    let error = manager
        .get_or_create_shell("terminated-guard".to_string(), workspace_path)
        .await
        .expect_err("terminated session must not create a new shell");
    assert!(
        error.contains("force-terminated"),
        "unexpected error: {error}"
    );
    assert_eq!(manager.shell_count().await, 0);
}

/// Issue #2633: the termination flag starts unset and is flipped by the
/// `BuiltinMCPServer::mark_session_terminated` hook used during teardown.
#[tokio::test]
async fn workspace_server_termination_flag_roundtrip() {
    use crate::mcp::builtin::BuiltinMCPServer;

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let session_manager = Arc::new(
        crate::session::SessionManager::new_with_base_dir(temp_dir.path().to_path_buf())
            .expect("session manager"),
    );
    let server = WorkspaceServer::new("flag-session".to_string(), session_manager);

    assert!(!server.is_session_terminated());
    server.mark_session_terminated();
    assert!(server.is_session_terminated());
}

#[tokio::test]
async fn force_kills_persistent_shell_without_leaving_manager_entry() {
    let _guard = crate::state::lock_test_global_state().await;
    crate::state::reset_state();

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let workspace_path = temp_dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_path).expect("workspace directory");
    let manager = persistent_shell::PersistentShellManager::new();

    manager
        .get_or_create_shell("persistent-cancel".to_string(), workspace_path)
        .await
        .expect("persistent shell");
    assert_eq!(manager.shell_count().await, 1);

    assert!(manager
        .force_kill_shell("persistent-cancel")
        .await
        .expect("force kill shell"));
    assert_eq!(manager.shell_count().await, 0);
}

// #3113: force-killing a persistent shell must take its whole process tree
// with it — background jobs and Start-Process children included.
#[cfg(unix)]
#[tokio::test]
async fn force_kills_persistent_shell_children_too() {
    let _guard = crate::state::lock_test_global_state().await;
    crate::state::reset_state();

    let temp_dir = tempfile::tempdir().expect("temp dir");
    let workspace_path = temp_dir.path().join("workspace");
    std::fs::create_dir_all(&workspace_path).expect("workspace directory");
    let manager = persistent_shell::PersistentShellManager::new();

    let (stdout, _stderr, _code, _cwd) = manager
        .execute(
            "tree-kill".to_string(),
            workspace_path,
            "sleep 120 & echo child_pid=$!",
        )
        .await
        .expect("start background child");
    let child_pid: u32 = stdout
        .lines()
        .filter_map(|line| line.trim().strip_prefix("child_pid="))
        .filter_map(|value| value.trim().parse::<u32>().ok())
        .last()
        .expect("echoed child pid");
    assert!(
        crate::utils::process::process_is_alive(child_pid).unwrap_or(false),
        "background child {child_pid} should be alive before the kill"
    );

    assert!(manager
        .force_kill_shell("tree-kill")
        .await
        .expect("force kill shell"));

    // Signals are delivered synchronously but reaping is not; poll briefly.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !crate::utils::process::process_is_alive(child_pid).unwrap_or(false) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "background child {child_pid} survived force_kill_shell"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

#[test]
fn test_extract_teamwork_alias_relative_path() {
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path("@teamwork"),
        Some(".")
    );
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path("@teamwork/coordination/KANBAN.md"),
        Some("coordination/KANBAN.md")
    );
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path("@teamwork\\coordination\\KANBAN.md"),
        Some("coordination\\KANBAN.md")
    );

    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path(".libragent/teamwork"),
        Some(".")
    );
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path(
            ".libragent/teamwork/coordination/KANBAN.md"
        ),
        Some("coordination/KANBAN.md")
    );
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path(
            ".libragent\\teamwork\\coordination\\KANBAN.md"
        ),
        Some("coordination\\KANBAN.md")
    );

    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path("src/main.rs"),
        None
    );
    assert_eq!(
        WorkspaceServer::extract_teamwork_alias_relative_path("docs/README.md"),
        None
    );
}

#[test]
fn test_extract_absolute_teamwork_relative_path_for_new_files() {
    let temp_dir = tempfile::tempdir().expect("temp dir");
    let teamwork_root = temp_dir.path().join("teamwork-artifacts").join("session-1");
    std::fs::create_dir_all(&teamwork_root).expect("create teamwork root");

    let new_file = teamwork_root.join("coordination").join("KANBAN.md");
    let relative =
        WorkspaceServer::extract_absolute_teamwork_relative_path(&new_file, &teamwork_root)
            .expect("new absolute path under teamwork root must map to relative");
    assert_eq!(relative, "coordination/KANBAN.md");

    let outside = temp_dir.path().join("outside.md");
    assert!(
        WorkspaceServer::extract_absolute_teamwork_relative_path(&outside, &teamwork_root)
            .is_none()
    );

    let traversal = teamwork_root.join("..").join("outside.md");
    assert!(
        WorkspaceServer::extract_absolute_teamwork_relative_path(&traversal, &teamwork_root)
            .is_none(),
        "parent-dir components after the teamwork root must be rejected"
    );
}

// #2946: the manager the file tools get must accept writes in the OS temp
// directory (where a shell without our env lands) and in the session scratch
// directory (`TMPDIR`), and still refuse a path nobody allowed. The session
// manager and the workspace live under `target/`, so the scratch directory is
// outside the OS temp directory and its acceptance cannot come from that root.
#[tokio::test]
async fn file_tool_manager_allows_os_temp_and_scratch_writes() {
    let session_id = "temp-roots-session";
    let base_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("session-scratch-wiring-tests")
        .join(format!("run-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);

    let session_manager = Arc::new(
        crate::session::SessionManager::new_with_base_dir(base_dir.clone())
            .expect("session manager"),
    );
    let scratch = session_manager.get_session_scratch_dir_unverified(session_id);
    std::fs::create_dir_all(&scratch).expect("scratch dir");

    // The roots the session adds are exactly the OS temp dir and its scratch dir.
    assert_eq!(
        super::file_tool_extra_roots(&session_manager, session_id),
        vec![std::env::temp_dir(), scratch.clone()]
    );

    let server = WorkspaceServer::new(session_id.to_string(), session_manager.clone());
    let manager = server.get_file_tool_manager(session_id).await;
    let validator = manager.get_security_validator();

    for dir in [std::env::temp_dir(), scratch.clone()] {
        let target = dir.join("libragent-scratch-wiring-probe.txt");
        validator
            .validate_path_for_write(&target.display().to_string())
            .unwrap_or_else(|error| panic!("{dir:?} must be writable: {error}"));
        std::fs::write(&target, b"ok").expect("probe write");
        std::fs::remove_file(&target).expect("probe cleanup");
    }

    // A directory nobody allowed is still refused.
    let outside = base_dir.join("outside").join("note.txt");
    let error = validator
        .validate_path_for_write(&outside.display().to_string())
        .expect_err("an unrelated outside path stays refused");
    assert!(
        matches!(
            error,
            crate::mcp::builtin::utils::SecurityError::OutsideWorkspaceRoot(_)
        ),
        "expected OutsideWorkspaceRoot, got {error:?}"
    );

    std::fs::remove_dir_all(&base_dir).expect("test data cleanup");
}
