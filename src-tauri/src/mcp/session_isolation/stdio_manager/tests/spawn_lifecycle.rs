//! Stdio spawn and execution-routing tests (#3684).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; shared doubles come from `super::harness`.

use super::harness::*;

/// Manager whose only server answers `initialize` and then exits, so listing its tools fails.
#[cfg(unix)]
fn create_dying_server_manager() -> SessionMCPManager {
    let init_response = r#"{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"dying","version":"1"}}}"#;
    let mut configs = HashMap::new();
    configs.insert(
        "dying".to_string(),
        MCPServerConfig {
            name: Some("dying".to_string()),
            transport: TransportConfig::Stdio {
                command: "sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    format!("read line; printf '%s\\n' '{init_response}'"),
                ],
                env: HashMap::new(),
            },
            authentication: None,
            metadata: None,
            provenance: None,
        },
    );
    let config = SessionIsolationConfig {
        idle_timeout_minutes: 5,
        cleanup_interval_minutes: 5,
        process_startup_timeout_seconds: 5,
        max_restart_attempts: 0,
        http_connection_pool_size: 10,
    };
    SessionMCPManager::new(
        "dying-session".to_string(),
        configs,
        config,
        std::env::current_dir().unwrap(),
        create_test_channel_event_tx(),
    )
}

#[tokio::test]
async fn test_lazy_spawn() {
    // Skip if python3 is not available in this environment (CI/CD safety).
    // Using an upfront check avoids silently passing after all assertions are skipped.
    if !std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        eprintln!("Skipping integration test: python3 not available");
        return;
    }

    let _state = lock_spawn_test_state().await;
    let manager = create_integration_manager();

    // 1. Initial state: No processes
    {
        let processes = manager.active_processes.read().await;
        assert_eq!(
            processes.len(),
            0,
            "Should have practically 0 processes initially"
        );
    }

    // 2. Trigger spawn
    let result = manager.ensure_process_running("test-server").await;
    assert!(
        result.is_ok(),
        "Failed to spawn process: {:?}",
        result.err()
    );

    // 3. Verify process exists
    {
        let processes = manager.active_processes.read().await;
        assert_eq!(processes.len(), 1, "Should have 1 process active");
        assert!(processes.contains_key("test-server"));
    }
}

#[tokio::test]
async fn test_multiple_spawn_attempts_are_serialized() {
    // Skip if python3 is not available. Checking upfront ensures that if the
    // dependency is missing, the test skips cleanly rather than silently passing
    // after all 5 concurrent spawn attempts fail inside the loop.
    if !std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        eprintln!("Skipping integration test: python3 not available");
        return;
    }

    let _state = lock_spawn_test_state().await;
    let manager = create_integration_manager();

    // Spawn multiple tasks concurrently trying to start the same server
    let mut handles = vec![];
    for _ in 0..5 {
        let m = manager.clone();
        handles.push(tokio::spawn(async move {
            m.ensure_process_running("test-server").await
        }));
    }

    // All tasks must succeed — python3 is confirmed available above
    for h in handles {
        let res = h.await.unwrap();
        assert!(res.is_ok(), "Concurrent spawn failed: {:?}", res.err());
    }

    // Verify serialization: exactly 1 process created despite 5 concurrent attempts
    {
        let processes = manager.active_processes.read().await;
        assert_eq!(
            processes.len(),
            1,
            "Should have exactly 1 process despite concurrent spawn attempts"
        );
    }
}

/// #2858 S6: two backends can run on one profile at the same time. Each must
/// spawn its own stdio child, and stopping one must leave the other's child
/// running and answering — neither may share a child, a pid file, or a lock.
#[tokio::test]
async fn two_backends_on_one_profile_each_run_their_own_stdio_child() {
    if !std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        eprintln!("Skipping integration test: python3 not available");
        return;
    }

    let _state = lock_spawn_test_state().await;

    // One profile directory, shared by both "backends", as two app instances would.
    let profile_dir =
        std::env::temp_dir().join(format!("libragent-two-backends-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&profile_dir).expect("shared profile directory");
    let _profile_guard = TempDirGuard(profile_dir.clone());
    let first_pid_file = profile_dir.join("backend-a.pid");
    let second_pid_file = profile_dir.join("backend-b.pid");

    let mut first = create_integration_manager_with_workspace(profile_dir.clone());
    let mut second = create_integration_manager_with_workspace(profile_dir.clone());
    record_child_pid(&mut first, &first_pid_file);
    record_child_pid(&mut second, &second_pid_file);
    emit_mock_tool(&mut first);
    emit_mock_tool(&mut second);

    let read_pid = |path: &Path| -> u32 {
        std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("{} was never written: {e}", path.display()))
            .trim()
            .parse()
            .unwrap_or_else(|e| panic!("{} does not hold a pid: {e}", path.display()))
    };

    first
        .ensure_process_running("test-server")
        .await
        .expect("first backend spawns its child");
    second
        .ensure_process_running("test-server")
        .await
        .expect("second backend spawns its own child");

    let first_pid = read_pid(&first_pid_file);
    let second_pid = read_pid(&second_pid_file);

    assert_eq!(
        first.active_processes.read().await.len(),
        1,
        "first backend owns exactly one child"
    );
    assert_eq!(
        second.active_processes.read().await.len(),
        1,
        "second backend owns its own child"
    );
    assert_ne!(
        first_pid, second_pid,
        "two backends must not share one stdio child"
    );
    assert!(pid_is_alive(first_pid), "first child is running");
    assert!(
        pid_is_alive(second_pid),
        "second child is running next to the first"
    );

    // Stopping one backend tears down only its own child.
    first.shutdown_all().await;
    assert!(
        wait_until_dead(first_pid, Duration::from_secs(10)).await,
        "the stopped backend's child must exit"
    );
    assert!(
        pid_is_alive(second_pid),
        "the other backend's child was killed by the first backend"
    );
    let tools = second
        .list_tools_with_init_timeout("test-server", Duration::from_secs(10))
        .await
        .expect("the surviving backend still answers after the other stopped");
    let tool_names: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
    assert!(
        tool_names.contains(&"mock_echo"),
        "surviving backend must still answer tools/list, got: {tool_names:?}"
    );

    second.shutdown_all().await;
    assert!(
        wait_until_dead(second_pid, Duration::from_secs(10)).await,
        "the second child exits when its own backend stops"
    );
}

#[tokio::test]
async fn test_spawn_uses_session_workspace_as_cwd() {
    if !std::process::Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        eprintln!("Skipping integration test: python3 not available");
        return;
    }

    let workspace_dir = std::env::temp_dir().join(format!(
        "libragent-session-workspace-{}",
        uuid::Uuid::new_v4()
    ));
    let cwd_capture_file = std::env::temp_dir().join(format!(
        "libragent-session-workspace-cwd-{}.txt",
        uuid::Uuid::new_v4()
    ));

    if workspace_dir.exists() {
        std::fs::remove_dir_all(&workspace_dir).unwrap();
    }
    if cwd_capture_file.exists() {
        std::fs::remove_file(&cwd_capture_file).unwrap();
    }

    let _state = lock_spawn_test_state().await;
    let mut manager = create_integration_manager_with_workspace(workspace_dir.clone());
    if let Some(config) = manager.server_configs.get_mut("test-server") {
        match &mut config.transport {
            TransportConfig::Stdio { env, .. } => {
                env.insert(
                    "MOCK_SERVER_CWD_FILE".to_string(),
                    cwd_capture_file.to_string_lossy().to_string(),
                );
            }
            _ => panic!("Expected Stdio transport"),
        }
    }

    let result = manager.ensure_process_running("test-server").await;
    assert!(
        result.is_ok(),
        "Session stdio startup failed: {:?}",
        result.err()
    );

    assert!(
        workspace_dir.exists(),
        "Session workspace should be created before spawning stdio MCP servers"
    );
    assert!(
        cwd_capture_file.exists(),
        "Mock server should capture its working directory"
    );

    let captured_cwd = std::fs::read_to_string(&cwd_capture_file).unwrap();
    let captured_cwd_path = PathBuf::from(captured_cwd.trim());
    assert!(
        canonicalize_existing_path(&captured_cwd_path)
            == canonicalize_existing_path(workspace_dir.as_path()),
        "Expected stdio MCP server cwd to be '{}', got '{}'",
        workspace_dir.display(),
        captured_cwd.trim()
    );

    {
        let mut processes = manager.active_processes.write().await;
        if let Some(process) = processes.remove("test-server") {
            process.shutdown().await;
        }
    }

    let _ = std::fs::remove_file(cwd_capture_file);
    let _ = std::fs::remove_dir_all(workspace_dir);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_tool_listing_drops_the_process_so_a_retry_spawns_a_new_one() {
    let _state = lock_spawn_test_state().await;
    let manager = create_dying_server_manager();

    let result = manager
        .list_tools_with_init_timeout("dying", Duration::from_secs(5))
        .await;

    assert!(result.is_err());
    // The broken client must not stay registered, or a retry would reuse it.
    assert!(manager.active_processes.read().await.is_empty());
}

#[cfg(not(windows))]
#[test]
fn host_session_spawns_the_configured_command_on_the_host() {
    let manager = create_test_manager();
    let env = HashMap::from([("TEST_VAR".to_string(), "test_value".to_string())]);
    let cmd = manager
        .host_command("test-server", "echo", &["hello".to_string()], &env)
        .expect("host command");
    let std_cmd = cmd.as_std();

    assert_eq!(std_cmd.get_program(), "echo");
    let args: Vec<_> = std_cmd.get_args().collect();
    assert_eq!(args, vec!["hello"]);
    assert!(std_cmd
        .get_envs()
        .any(|(key, value)| key == "TEST_VAR" && value == Some("test_value".as_ref())));
}

#[tokio::test]
async fn session_without_a_docker_record_runs_stdio_on_the_host() {
    let target = crate::mcp::session_isolation::exec_target::StdioExecTarget::for_session(None)
        .await
        .expect("target");
    assert!(target.container_session().is_none());
}
