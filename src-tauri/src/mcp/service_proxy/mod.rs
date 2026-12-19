//! Session-specific MCP service proxy (#3521, #3520, #2633).
//!
//! `MCPServiceProxy` binds one agent session to dedicated builtin MCP server
//! instances and session-isolated external managers. The implementation is
//! split into purposeful modules (issue #3668):
//!
//! - [`calls`] — tool-call routing, timeout, and JSON-RPC response shaping
//! - [`lifecycle`] — builder/create/reconstruct and the force-stop sweep
//! - [`tools`] — deterministic tool surface and per-session tool caches
//! - [`state`] — proxy state accessors (session binding, configured IDs #3520)
//! - [`contexts`] — parallel service-context collection
//!
//! This file keeps the type definitions, the module surface, and the
//! test-only `for_test` constructor.

use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

use super::builtin::BuiltinMCPServer;
use super::session_isolation::{HttpSessionManager, SessionMCPManager};
use super::types::MCPTool;

pub mod builder;
mod calls;
mod contexts;
pub mod factory;
mod lifecycle;
pub mod routing;
mod state;
mod tools;
pub mod types;

#[cfg(test)]
mod determinism_tests;

pub use builder::MCPServiceProxyBuilder;
pub use types::{ProxyConfig, SessionManagers, SharedManagers};

/// Outcome of a force-stop sweep across every builtin server of one proxy.
///
/// The sweep always attempts every server; `killed` is the real total of
/// resources killed and `failures` carries one entry per failing server, so
/// partial cleanup is reported honestly instead of collapsing to zero
/// (issue #2633 S2.1).
#[derive(Debug, Default)]
pub struct ForceStopReport {
    /// Total resources really killed across all servers.
    pub killed: usize,
    /// Per-server failure descriptions (`server_id: error`).
    pub failures: Vec<String>,
}

/// Session-specific MCP service proxy
///
/// Each proxy instance is bound to a single agent session and holds dedicated
/// instances of builtin MCP servers. This ensures complete isolation of tool
/// state and context across concurrent sessions.
#[derive(Debug)]
pub struct MCPServiceProxy {
    /// The session this proxy is bound to
    session_id: String,

    /// Session-specific builtin server instances
    /// Key: tool_id (e.g., "knowledge", "planning")
    /// Value: shared handle to a builtin server instance. Arc-sharing lets a
    /// builtins-only proxy recreate keep the live instances (and their
    /// in-memory state) of the still-enabled builtins (issue #3521).
    builtin_servers: HashMap<String, Arc<dyn BuiltinMCPServer>>,

    /// Cached tools from session-isolated stdio servers
    /// Key: server_name, Value: list of tools
    /// This cache is populated during session creation (eager tool discovery)
    session_stdio_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,

    /// Cached tools from session-isolated HTTP servers
    /// Key: server_name, Value: list of tools
    session_http_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,

    /// Session-specific managers
    session_managers: SessionManagers,

    /// Tool execution timeout in seconds
    tool_timeout_seconds: u64,

    /// Indicates whether this proxy was created lazily for built-in tools only.
    is_builtin_only: bool,

    /// External MCP server IDs this proxy was configured with (#3520).
    ///
    /// Sorted and interior-mutable: the `Reuse` path of `create_proxy` keeps an
    /// existing proxy while the session's requested IDs change — a dropped
    /// server ID whose config failed to load leaves the live server *names*
    /// identical, so names can never converge. The request-boundary reconcile
    /// compares against this list instead.
    configured_mcp_server_ids: Arc<RwLock<Vec<String>>>,
}

/// Runtime handles shared between the old and the new proxy during a
/// builtins-only proxy recreate (issue #3521): the external session managers
/// and the per-session tool caches stay `Arc`-identical across the swap.
pub(crate) struct ProxyReuseHandles {
    pub(crate) stdio_manager: Arc<SessionMCPManager>,
    pub(crate) http_manager: Arc<HttpSessionManager>,
    pub(crate) stdio_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,
    pub(crate) http_tool_cache: Arc<RwLock<HashMap<String, Vec<MCPTool>>>>,
}

/// Test-only helpers for the deterministic-ordering regression tests (issue #3315).
#[cfg(test)]
impl MCPServiceProxy {
    /// Build a proxy with the given builtin servers and empty external tool
    /// caches, without the database and session-manager fixtures that
    /// [`Self::create`] needs. Builtin servers are inserted in the given order
    /// so tests can prove ordering does not depend on `HashMap` iteration.
    pub(crate) fn for_test(
        session_id: &str,
        builtin_servers: Vec<(String, Box<dyn BuiltinMCPServer>)>,
    ) -> Self {
        let (channel_event_tx, _channel_rx) =
            crate::mcp::session_isolation::channel_events::create_channel_event_bus();
        Self {
            session_id: session_id.to_string(),
            builtin_servers: builtin_servers
                .into_iter()
                .map(|(key, server)| (key, Arc::from(server)))
                .collect(),
            session_stdio_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_http_tool_cache: Arc::new(RwLock::new(HashMap::new())),
            session_managers: SessionManagers {
                http: Arc::new(HttpSessionManager::new(
                    session_id.to_string(),
                    HashMap::new(),
                )),
                stdio: Arc::new(SessionMCPManager::new(
                    session_id.to_string(),
                    HashMap::new(),
                    crate::mcp::session_isolation_config::SessionIsolationConfig::default(),
                    std::path::PathBuf::new(),
                    channel_event_tx,
                )),
            },
            tool_timeout_seconds: 30,
            is_builtin_only: false,
            configured_mcp_server_ids: Arc::new(RwLock::new(Vec::new())),
        }
    }
}
