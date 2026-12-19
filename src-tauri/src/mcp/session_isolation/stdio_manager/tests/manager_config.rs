//! Manager configuration and state unit tests (#3684).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; shared doubles come from `super::harness`.

use super::harness::*;

#[test]
fn test_manager_creation() {
    let manager = create_test_manager();
    assert_eq!(manager.session_id, "test-session");
    assert!(manager.has_server("test-server"));
    assert!(!manager.has_server("nonexistent-server"));
}

#[test]
fn test_has_server() {
    let manager = create_test_manager();
    assert!(manager.has_server("test-server"));
    assert!(!manager.has_server("unknown-server"));
}

#[test]
fn test_config_env_vars_are_preserved() {
    let manager = create_test_manager();
    let config = manager.server_configs.get("test-server").unwrap();

    match &config.transport {
        TransportConfig::Stdio { env, .. } => {
            assert_eq!(env.get("TEST_VAR"), Some(&"test_value".to_string()));
        }
        _ => panic!("Expected Stdio transport"),
    }
}

#[test]
fn test_idle_timeout_configuration() {
    let manager = create_test_manager();
    // Idle timeout should be 5 minutes (300 seconds)
    assert_eq!(manager.idle_timeout, Duration::from_secs(5 * 60));
}

/// Test that environment variables are correctly extracted from config
#[test]
fn test_env_vars_extraction() {
    let mut env_map = HashMap::new();
    env_map.insert("PATH".to_string(), "/custom/path".to_string());
    env_map.insert("CUSTOM_VAR".to_string(), "custom_value".to_string());

    let config = MCPServerConfig {
        name: Some("test".to_string()),
        transport: TransportConfig::Stdio {
            command: "test".to_string(),
            args: vec![],
            env: env_map.clone(),
        },
        authentication: None,
        metadata: None,
        provenance: None,
    };

    match &config.transport {
        TransportConfig::Stdio { env, .. } => {
            assert_eq!(env.len(), 2);
            assert_eq!(env.get("PATH"), Some(&"/custom/path".to_string()));
            assert_eq!(env.get("CUSTOM_VAR"), Some(&"custom_value".to_string()));
        }
        _ => panic!("Expected Stdio transport"),
    }
}

/// Test that environment isolation is enforced
/// Note: This is a design verification test - we verify that env_clear IS called
#[test]
fn test_env_clear_in_spawn_logic() {
    // This test documents the expected behavior:
    // We MUST call env_clear() to prevent secret leakage from the host process
    // Then we selectively whitelist essential variables like PATH

    let source = include_str!("../lifecycle.rs");

    // Verify that env_clear() IS present in the spawn logic
    assert!(
        source.contains("cmd.env_clear()"),
        "stdio_manager MUST call env_clear() to isolate process environment"
    );

    // Verify that isolated env vars are applied after env_clear()
    assert!(
        source.contains("get_isolated_env"),
        "stdio_manager must apply whitelisted env via get_isolated_env()"
    );

    assert!(
        source.contains("cmd.current_dir(&self.workspace_dir)"),
        "stdio_manager must launch session MCP servers from the session workspace"
    );

    assert!(
        source.contains("log_spawn_path_diagnostics"),
        "stdio_manager must log PATH/command resolution diagnostics on spawn"
    );

    assert!(
        source.contains("MCP_STDIO_STDERR_MUST_NOT_INHERIT"),
        "lifecycle must document that CREATE_NO_WINDOW requires non-inherited stderr \
         (see channel_transport::configure_mcp_child_stdio)"
    );
}

/// Test SessionMCPError variants
#[test]
fn test_error_types() {
    let err1 = SessionMCPError::ServerNotFound("test".to_string());
    assert!(format!("{:?}", err1).contains("ServerNotFound"));

    let err2 = SessionMCPError::SpawnFailed("spawn error".to_string());
    assert!(format!("{:?}", err2).contains("SpawnFailed"));

    let err3 = SessionMCPError::InvalidTransport("wrong type".to_string());
    assert!(format!("{:?}", err3).contains("InvalidTransport"));
}

/// Test that command and args are properly structured
#[test]
fn test_command_args_structure() {
    let mut configs = HashMap::new();
    configs.insert(
        "npx-server".to_string(),
        MCPServerConfig {
            name: Some("npx-server".to_string()),
            transport: TransportConfig::Stdio {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-example".to_string(),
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
        process_startup_timeout_seconds: 30,
        max_restart_attempts: 0,
        http_connection_pool_size: 10,
    };

    let manager = SessionMCPManager::new(
        "test".to_string(),
        configs,
        config,
        std::env::current_dir().unwrap(),
        create_test_channel_event_tx(),
    );
    let server_config = manager.server_configs.get("npx-server").unwrap();

    match &server_config.transport {
        TransportConfig::Stdio { command, args, .. } => {
            assert_eq!(command, "npx");
            assert_eq!(args.len(), 2);
            assert_eq!(args[0], "-y");
            assert_eq!(args[1], "@modelcontextprotocol/server-example");
        }
        _ => panic!("Expected Stdio transport"),
    }
}

/// Test session ID tracking
#[test]
fn test_session_id_tracking() {
    let manager = create_test_manager();
    assert_eq!(manager.session_id, "test-session");
}

/// Test that activity tracking structures are initialized
#[tokio::test]
async fn test_activity_tracking_initialization() {
    let manager = create_test_manager();

    let activity = manager.last_activity.read().await;
    assert_eq!(activity.len(), 0, "Activity map should be empty initially");

    let processes = manager.active_processes.read().await;
    assert_eq!(processes.len(), 0, "Process map should be empty initially");
}
