//! Shared doubles and process utilities for the stdio_manager tests (#3684),
//! extracted verbatim from the former single-file `tests.rs`. `SessionMCPManager`
//! is rebased one level deeper (`super::super::`) for the new module depth;
//! every other path is unchanged. Test modules reach these through
//! `use super::harness::*;`.

pub use super::super::SessionMCPManager;
pub use crate::mcp::session_isolation::error::SessionMCPError;
pub use crate::mcp::session_isolation_config::SessionIsolationConfig;
pub use crate::mcp::types::{MCPServerConfig, TransportConfig};
pub use std::collections::HashMap;
pub use std::path::{Path, PathBuf};
pub use std::time::Duration;

pub fn create_test_channel_event_tx(
) -> crate::mcp::session_isolation::channel_events::ChannelEventSender {
    crate::mcp::session_isolation::channel_events::create_detached_channel_event_sender()
}

pub fn canonicalize_existing_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Stdio spawn reads the *global* session repository to resolve workspace
/// isolation, while other test suites reset that global state inside
/// `state::lock_test_global_state()`. Spawning tests must hold the same lock
/// and own a live `sessions` table, or a concurrent reset swaps the in-memory
/// DB out from under them ("no such table: sessions").
pub async fn lock_spawn_test_state() -> tokio::sync::MutexGuard<'static, ()> {
    let guard = crate::state::lock_test_global_state().await;
    crate::state::reset_state();

    let db = sea_orm::Database::connect("sqlite::memory:")
        .await
        .expect("in-memory database for stdio spawn tests");
    use sea_orm::ConnectionTrait;
    let schema = sea_orm::Schema::new(db.get_database_backend());
    db.execute(
        db.get_database_backend()
            .build(&schema.create_table_from_entity(crate::entity::session::Entity)),
    )
    .await
    .expect("sessions table for stdio spawn tests");
    crate::lifecycle::repositories::init_repositories(&db).await;

    guard
}

/// Helper to create a test manager with a simple echo server config
pub fn create_test_manager() -> SessionMCPManager {
    let mut configs = HashMap::new();
    let mut env_vars = HashMap::new();
    env_vars.insert("TEST_VAR".to_string(), "test_value".to_string());

    // Use a simple command that exists on all platforms
    #[cfg(windows)]
    let command = "cmd.exe";
    #[cfg(not(windows))]
    let command = "echo";

    configs.insert(
        "test-server".to_string(),
        MCPServerConfig {
            name: Some("test-server".to_string()),
            transport: TransportConfig::Stdio {
                command: command.to_string(),
                args: vec![],
                env: env_vars,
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

    SessionMCPManager::new(
        "test-session".to_string(),
        configs,
        config,
        std::env::current_dir().unwrap(),
        create_test_channel_event_tx(),
    )
}

/// Helper to create a test manager that can run real processes
pub fn create_integration_manager_with_workspace(
    workspace_dir: std::path::PathBuf,
) -> SessionMCPManager {
    let mut configs = HashMap::new();
    let mock_server_path = std::env::current_dir()
        .unwrap()
        .join("tests")
        .join("mock_server.py");
    configs.insert(
        "test-server".to_string(),
        MCPServerConfig {
            name: Some("test-server".to_string()),
            transport: TransportConfig::Stdio {
                command: "python3".to_string(),
                args: vec![mock_server_path.to_string_lossy().to_string()],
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

    SessionMCPManager::new(
        "test-session".to_string(),
        configs,
        config,
        workspace_dir,
        create_test_channel_event_tx(),
    )
}

pub fn create_integration_manager() -> SessionMCPManager {
    create_integration_manager_with_workspace(std::env::current_dir().unwrap())
}

/// Points a manager's mock server at the file where it writes its own pid.
pub fn record_child_pid(manager: &mut SessionMCPManager, pid_file: &Path) {
    let config = manager
        .server_configs
        .get_mut("test-server")
        .expect("test-server config");
    match &mut config.transport {
        TransportConfig::Stdio { env, .. } => {
            env.insert(
                "MOCK_SERVER_PID_FILE".to_string(),
                pid_file.to_string_lossy().to_string(),
            );
        }
        _ => panic!("Expected Stdio transport"),
    }
}

/// Instant check: is this process id currently running?
pub fn pid_is_alive(pid: u32) -> bool {
    crate::utils::process::process_is_alive(pid).unwrap_or(false)
}

/// Waits up to `timeout` for the process id to exit; true once it is gone.
pub async fn wait_until_dead(pid: u32, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if !pid_is_alive(pid) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Removes a temp directory when dropped, so a failed assertion cannot leak it.
pub struct TempDirGuard(pub PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Makes the mock server list a static tool so a `tools/list` answer can be
/// asserted on its content instead of discarded.
pub fn emit_mock_tool(manager: &mut SessionMCPManager) {
    let config = manager
        .server_configs
        .get_mut("test-server")
        .expect("test-server config");
    match &mut config.transport {
        TransportConfig::Stdio { env, .. } => {
            env.insert("MOCK_SERVER_EMIT_TOOLS".to_string(), "1".to_string());
        }
        _ => panic!("Expected Stdio transport"),
    }
}
