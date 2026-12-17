use super::super::service_proxy::MCPServiceProxy;
use super::super::session_isolation::{HttpSessionManager, SessionMCPManager};
use super::super::session_isolation_config::SessionIsolationConfig;
use super::background_discovery::{spawn_background_tool_loading, BackgroundDiscoveryPlan};
use super::proxy_config::{
    apply_startup_timeout_settings, decide_existing_proxy_disposition,
    load_requested_server_configs, mask_server_secrets, ExistingProxyDisposition,
};
use super::runtime_updates::{
    apply_config_load_failed, apply_http_connecting, apply_loading_tool_config,
    apply_proxy_created, apply_server_discovering, apply_server_failed,
    build_bootstrap_runtime_state, update_runtime_state_store,
};
use super::MCPServiceProxyManager;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::runtime_state::{SessionRuntimeState, SessionRuntimeTransport};
use crate::session::SessionManager;
use futures::FutureExt;
use sea_orm::DatabaseConnection;
use std::any::Any;
use std::collections::HashMap;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::{Mutex, RwLock};
use tokio::task::JoinSet;

struct HttpStartupResult {
    server_name: String,
    outcome: Result<(), String>,
}

fn describe_panic_payload(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        return (*message).to_string();
    }
    "unknown panic payload".to_string()
}

/// On Reuse for builtin-only sessions, ensure the store reports ready even if a
/// prior path left an incomplete snapshot (proxy exists, ready=false).
pub fn promote_builtin_reuse_runtime_state(
    current: SessionRuntimeState,
    has_external_servers: bool,
) -> SessionRuntimeState {
    if !has_external_servers && !current.proxy.ready {
        SessionRuntimeState::builtin_ready()
    } else {
        current
    }
}

struct CreateProxyMetrics<'a> {
    session_id: &'a str,
    outcome: &'a str,
    stdio_servers: usize,
    http_servers: usize,
    runtime_state_emits: u32,
    total_ms: u128,
    config_load_ms: u128,
    cleanup_ms: u128,
    settings_ms: u128,
    http_startup_ms: u128,
    proxy_build_ms: u128,
}

fn log_create_proxy_metrics(metrics: &CreateProxyMetrics<'_>) {
    log::info!(
        "proxy_init_metrics session_id={} outcome={} stdio_servers={} http_servers={} runtime_state_emits={} total_ms={} config_load_ms={} cleanup_ms={} settings_ms={} http_startup_ms={} proxy_build_ms={}",
        metrics.session_id,
        metrics.outcome,
        metrics.stdio_servers,
        metrics.http_servers,
        metrics.runtime_state_emits,
        metrics.total_ms,
        metrics.config_load_ms,
        metrics.cleanup_ms,
        metrics.settings_ms,
        metrics.http_startup_ms,
        metrics.proxy_build_ms
    );
}

async fn cleanup_session_resources(manager: &MCPServiceProxyManager, session_id: &str) {
    manager.proxy_readiness.write().await.remove(session_id);
    // Keep the per-session sequence floor across a cleanup + recreate cycle.
    // Dropping the state outright restarts the sequence at 1, so the UI can
    // observe a sequence older than one it already applied (#3519). A default
    // tombstone is invisible to readers: `get_runtime_state` already falls back
    // to `SessionRuntimeState::default()`.
    let mut runtime_states = manager.runtime_states.write().await;
    let retained_sequence = runtime_states
        .remove(session_id)
        .map(|state| state.sequence)
        .unwrap_or_default();
    if retained_sequence > 0 {
        runtime_states.insert(
            session_id.to_string(),
            SessionRuntimeState {
                sequence: retained_sequence,
                ..SessionRuntimeState::default()
            },
        );
    }
    drop(runtime_states);
    manager
        .session_server_configs
        .write()
        .await
        .remove(session_id);
    manager.server_retry_states.clear_session(session_id).await;
    if let Some(old_mgr) = manager
        .session_stdio_managers
        .write()
        .await
        .remove(session_id)
    {
        super::management::shutdown_stdio_manager_with_timeout(
            old_mgr,
            session_id,
            "cleanup_session_resources",
        )
        .await;
    }
    manager
        .session_http_managers
        .write()
        .await
        .remove(session_id);
}

async fn start_http_servers_in_parallel(
    http_manager: &HttpSessionManager,
    http_configs: &HashMap<String, crate::mcp::types::MCPServerConfig>,
    startup_timeout: Duration,
) -> Vec<HttpStartupResult> {
    let mut tasks: JoinSet<HttpStartupResult> = JoinSet::new();

    for (server_name, config) in http_configs {
        let manager = http_manager.clone();
        let server_name = server_name.clone();
        let config = config.clone();
        tasks.spawn(async move {
            let panic_server_name = server_name.clone();
            let outcome = match AssertUnwindSafe(async move {
                match tokio::time::timeout(
                    startup_timeout,
                    manager.start_server(&server_name, config),
                )
                .await
                {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(_) => Err(format!(
                        "HTTP server '{}' startup timed out after {}s",
                        server_name,
                        startup_timeout.as_secs()
                    )),
                }
            })
            .catch_unwind()
            .await
            {
                Ok(result) => result,
                Err(payload) => Err(format!(
                    "HTTP server '{}' startup panicked: {}",
                    panic_server_name,
                    describe_panic_payload(payload.as_ref())
                )),
            };
            HttpStartupResult {
                server_name: panic_server_name,
                outcome,
            }
        });
    }

    let mut results = Vec::with_capacity(http_configs.len());
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok(startup_result) => results.push(startup_result),
            Err(error) => {
                log::error!("HTTP server startup task join failed: {:?}", error);
            }
        }
    }
    results.sort_by(|left, right| left.server_name.cmp(&right.server_name));
    results
}

impl MCPServiceProxyManager {
    /// Create a new proxy manager
    ///
    /// # Arguments
    /// * `db` - Shared SeaORM database connection
    /// * `session_manager` - Shared SessionManager for workspace/attachments
    pub fn new(db: Arc<DatabaseConnection>, session_manager: Arc<SessionManager>) -> Self {
        Self::new_with_config(db, session_manager, SessionIsolationConfig::default())
    }

    /// Create a new proxy manager with custom configuration
    ///
    /// # Arguments
    /// * `db` - Shared SeaORM database connection
    /// * `session_manager` - Shared SessionManager for workspace/attachments
    /// * `config` - Session isolation configuration
    pub fn new_with_config(
        db: Arc<DatabaseConnection>,
        session_manager: Arc<SessionManager>,
        config: SessionIsolationConfig,
    ) -> Self {
        let manager = Self {
            proxies: Arc::new(RwLock::new(HashMap::new())),
            session_stdio_managers: Arc::new(RwLock::new(HashMap::new())),
            session_http_managers: Arc::new(RwLock::new(HashMap::new())),
            db,
            session_manager,
            cleanup_task: Arc::new(Mutex::new(None)),
            cleanup_shutdown: Arc::new(AtomicBool::new(false)),
            config,
            proxy_readiness: Arc::new(RwLock::new(HashMap::new())),
            creation_guards: Arc::new(Mutex::new(HashMap::new())),
            runtime_states: Arc::new(RwLock::new(HashMap::new())),
            session_server_configs: Arc::new(RwLock::new(HashMap::new())),
            server_retry_states: Default::default(),
            process_cancel_pending: Arc::new(Mutex::new(std::collections::HashSet::new())),
            session_executions: Arc::new(Mutex::new(std::collections::HashMap::new())),
            #[cfg(test)]
            lazy_creation_holds: Arc::new(Mutex::new(std::collections::HashMap::new())),
        };

        manager.start_cleanup_task();
        manager
    }

    /// Create a new proxy manager from static singleton references
    ///
    /// This is a convenience constructor that retrieves the global MCP manager
    /// and SeaORM database connection from the application state and creates Arc references.
    pub fn new_from_static_refs() -> Self {
        use crate::state::get_database_connection;

        let db = get_database_connection();
        let db_arc = Arc::new(db.clone());
        let session_manager =
            crate::session::get_session_manager().expect("SessionManager not initialized");
        let session_manager_arc = Arc::new(session_manager.clone());

        Self::new(db_arc, session_manager_arc)
    }

    /// Create a new session-specific proxy with dedicated tool instances
    ///
    /// # Arguments
    /// * `session_id` - Unique identifier for the agent session
    /// * `tool_ids` - List of builtin tool IDs to initialize (e.g., ["knowledge", "planning"])
    /// * `mcp_server_ids` - List of external MCP server IDs to connect (from agent config)
    ///
    /// # Returns
    /// * `Ok(Arc<MCPServiceProxy>)` - Session-bound proxy instance
    /// * `Err(String)` - Error message if proxy creation fails
    pub async fn create_proxy(
        &self,
        session_id: String,
        tool_ids: Vec<String>,
        mcp_server_ids: Vec<String>,
        dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    ) -> Result<Arc<MCPServiceProxy>, String> {
        let total_start = Instant::now();
        // Per-session tokio Mutex intentionally held across HTTP startup and publish.
        // This is single-flight for the same session_id, not a std::Mutex / worker-thread
        // hazard. Different sessions do not share this lock.
        let session_guard = self.session_creation_guard(&session_id).await;
        let _session_lock = session_guard.lock().await;

        let config_load_start = Instant::now();
        let loaded = load_requested_server_configs(&mcp_server_ids, &tool_ids, &session_id).await;
        let config_load_ms = config_load_start.elapsed().as_millis();
        let stdio_server_count = loaded.stdio_configs.len();
        let http_server_count = loaded.http_configs.len();
        let mut runtime_state_emits = 0u32;
        let mut cleanup_ms = 0u128;
        let mut settings_ms = 0u128;
        let mut http_startup_ms = 0u128;
        let mut proxy_build_ms = 0u128;

        if let Some(existing) = self.get_proxy(&session_id).await {
            let mut existing_builtin_ids = existing.builtin_tool_ids();
            existing_builtin_ids.sort();
            existing_builtin_ids.dedup();

            let existing_external_server_names = existing.configured_external_server_names().await;
            match decide_existing_proxy_disposition(
                &existing_builtin_ids,
                &existing_external_server_names,
                &loaded.requested_builtin_ids,
                &loaded.requested_external_server_names,
                loaded.config_load_error.is_some(),
            ) {
                ExistingProxyDisposition::Reuse => {
                    if let Some(load_error) = loaded.config_load_error.as_ref() {
                        log::warn!(
                            "Reusing existing proxy for session {} because MCP server configs could not be loaded: {}",
                            session_id,
                            load_error
                        );
                    } else {
                        log::debug!("Proxy already exists for session: {}", session_id);
                    }
                    self.session_server_configs
                        .write()
                        .await
                        .insert(session_id.clone(), loaded.clone());
                    // #3520: the live servers stay, but the session's requested
                    // IDs may have changed — a dropped ID whose config failed to
                    // load leaves `existing_external_server_names` identical, so
                    // this is the only place the reconcile can converge from.
                    // Only record the requested IDs when the configs actually
                    // loaded (gatekeeper G1.2): on a transient load error the
                    // unloaded IDs must stay unrecorded so later turns retry
                    // them instead of reconciling as already configured.
                    if loaded.config_load_error.is_none() {
                        existing
                            .set_configured_mcp_server_ids(mcp_server_ids.clone())
                            .await;
                    }
                    // Lazy ensure_builtin_proxy writes ready with no dispatcher (no emit).
                    // On Reuse, promote incomplete snapshots and force-emit the store's
                    // authoritative state so FE remounts leave Hydrating.
                    let runtime_state = promote_builtin_reuse_runtime_state(
                        self.get_runtime_state(&session_id).await,
                        loaded.has_external_servers(),
                    );
                    let update_result = self
                        .set_runtime_state(&session_id, runtime_state, dispatcher.as_deref())
                        .await;
                    if update_result.emitted {
                        runtime_state_emits += 1;
                    } else if let Some(dispatcher) = dispatcher.as_deref() {
                        if super::runtime_updates::emit_runtime_state(
                            &session_id,
                            &update_result.runtime_state,
                            Some(dispatcher),
                        ) {
                            runtime_state_emits += 1;
                        }
                    }

                    // Re-entering a session retries its failed servers (not the ones that are
                    // still starting in the background).
                    if let Err(error) = self
                        .retry_failed_servers(
                            &session_id,
                            None,
                            super::retry_policy::RetryTrigger::Automatic,
                            dispatcher.clone(),
                        )
                        .await
                    {
                        log::warn!(
                            "Could not retry failed MCP servers on session reuse ({}): {}",
                            session_id,
                            error
                        );
                    }
                    log_create_proxy_metrics(&CreateProxyMetrics {
                        session_id: &session_id,
                        outcome: "reused",
                        stdio_servers: stdio_server_count,
                        http_servers: http_server_count,
                        runtime_state_emits,
                        total_ms: total_start.elapsed().as_millis(),
                        config_load_ms,
                        cleanup_ms,
                        settings_ms,
                        http_startup_ms,
                        proxy_build_ms,
                    });
                    return Ok(existing);
                }
                ExistingProxyDisposition::Fail => {
                    let load_error = loaded
                        .config_load_error
                        .as_deref()
                        .unwrap_or("unknown error");
                    log_create_proxy_metrics(&CreateProxyMetrics {
                        session_id: &session_id,
                        outcome: "config_load_failed_builtin_mismatch",
                        stdio_servers: stdio_server_count,
                        http_servers: http_server_count,
                        runtime_state_emits,
                        total_ms: total_start.elapsed().as_millis(),
                        config_load_ms,
                        cleanup_ms,
                        settings_ms,
                        http_startup_ms,
                        proxy_build_ms,
                    });
                    return Err(format!(
                        "Failed to load MCP server configs for session {} while updating builtin tools: {}",
                        session_id, load_error
                    ));
                }
                ExistingProxyDisposition::RecreateBuiltinsOnly => {
                    log::warn!(
                        "Rebuilding proxy for session {} with a new builtin set only (builtin: {:?} -> {:?}, external unchanged: {:?})",
                        session_id,
                        existing_builtin_ids,
                        loaded.requested_builtin_ids,
                        existing_external_server_names
                    );
                    let old_handles = existing.reuse_handles();
                    let proxy_build_start = Instant::now();
                    let reuse_result = MCPServiceProxy::builder(
                        session_id.clone(),
                        self.db.clone(),
                        self.session_manager.clone(),
                        old_handles.http_manager.clone(),
                        old_handles.stdio_manager.clone(),
                    )
                    .with_tool_ids(tool_ids.clone())
                    // #3520: the rebuilt proxy must record the same requested
                    // IDs, or the reconcile would see an empty list and rebuild
                    // on every turn.
                    .with_mcp_server_ids(mcp_server_ids.clone())
                    .build_reusing(&existing)
                    .await;
                    if let Ok(new_proxy) = reuse_result {
                        let new_arc = Arc::new(new_proxy);
                        self.proxies
                            .write()
                            .await
                            .insert(session_id.clone(), new_arc.clone());
                        self.session_server_configs
                            .write()
                            .await
                            .insert(session_id.clone(), loaded.clone());
                        proxy_build_ms += proxy_build_start.elapsed().as_millis();

                        // Readiness, runtime state and retry state survive the swap:
                        // the external servers and their processes are the same
                        // objects. A lazy ensure_builtin_proxy writes ready with no
                        // dispatcher (no emit), so promote incomplete snapshots and
                        // force-emit the store's authoritative state — exactly like
                        // the Reuse path — to leave FE remounts out of Hydrating.
                        let runtime_state = promote_builtin_reuse_runtime_state(
                            self.get_runtime_state(&session_id).await,
                            loaded.has_external_servers(),
                        );
                        let update_result = self
                            .set_runtime_state(&session_id, runtime_state, dispatcher.as_deref())
                            .await;
                        if update_result.emitted {
                            runtime_state_emits += 1;
                        } else if let Some(dispatcher) = dispatcher.as_deref() {
                            if super::runtime_updates::emit_runtime_state(
                                &session_id,
                                &update_result.runtime_state,
                                Some(dispatcher),
                            ) {
                                runtime_state_emits += 1;
                            }
                        }

                        log_create_proxy_metrics(&CreateProxyMetrics {
                            session_id: &session_id,
                            outcome: "recreated_builtins_only",
                            stdio_servers: loaded.stdio_configs.len(),
                            http_servers: loaded.http_configs.len(),
                            runtime_state_emits,
                            total_ms: total_start.elapsed().as_millis(),
                            config_load_ms,
                            cleanup_ms: 0,
                            settings_ms: 0,
                            http_startup_ms: 0,
                            proxy_build_ms,
                        });
                        return Ok(new_arc);
                    }

                    log::error!(
                        "Builtins-only reuse failed for session {}; falling back to a full recreate",
                        session_id
                    );
                    self.proxies.write().await.remove(&session_id);
                    // Only a failed reuse build can fall through here: drop the
                    // stale proxy and let the common cleanup + full rebuild path
                    // below take over.
                }
                ExistingProxyDisposition::Recreate => {
                    log::warn!(
                        "Recreating proxy for session {} due to config mismatch (builtin: {:?} -> {:?}, external: {:?} -> {:?})",
                        session_id,
                        existing_builtin_ids,
                        loaded.requested_builtin_ids,
                        existing_external_server_names,
                        loaded.requested_external_server_names
                    );
                    self.proxies.write().await.remove(&session_id);
                }
            }
        }

        // Single cleanup for every rebuild path that did not return early:
        // Recreate, Fail, and a RecreateBuiltinsOnly that fell through because
        // its managers were gone or the reuse failed (issue #3521).
        let cleanup_start = Instant::now();
        cleanup_session_resources(self, &session_id).await;
        cleanup_ms += cleanup_start.elapsed().as_millis();

        let runtime_servers = loaded.runtime_servers.clone();
        if let Some(load_error) = loaded.config_load_error.clone() {
            let update_result = self
                .update_runtime_state(&session_id, dispatcher.as_deref(), |state| {
                    apply_config_load_failed(
                        state,
                        loaded.use_external_servers,
                        runtime_servers.clone(),
                        load_error.clone(),
                    );
                })
                .await;
            if update_result.emitted {
                runtime_state_emits += 1;
            }
            log_create_proxy_metrics(&CreateProxyMetrics {
                session_id: &session_id,
                outcome: "config_load_failed",
                stdio_servers: stdio_server_count,
                http_servers: http_server_count,
                runtime_state_emits,
                total_ms: total_start.elapsed().as_millis(),
                config_load_ms,
                cleanup_ms,
                settings_ms,
                http_startup_ms,
                proxy_build_ms,
            });
            return Err(format!(
                "Failed to load MCP server configs for session {}: {}",
                session_id, load_error
            ));
        }

        let settings_start = Instant::now();
        let config = apply_startup_timeout_settings(self.config.clone()).await;
        let workspace_dir =
            crate::session::resolve_session_workspace_dir(&self.session_manager, &session_id)
                .await?;
        settings_ms = settings_start.elapsed().as_millis();
        let tool_discovery_timeout = Duration::from_secs(config.process_startup_timeout_seconds);

        let (channel_event_tx, channel_event_rx) =
            crate::mcp::session_isolation::channel_events::create_channel_event_bus();
        crate::mcp::session_isolation::channel_dispatch::spawn_session_channel_dispatch_task(
            session_id.clone(),
            channel_event_rx,
        );

        let stdio_manager = SessionMCPManager::new(
            session_id.clone(),
            loaded.stdio_configs.clone(),
            config,
            workspace_dir,
            channel_event_tx,
        );
        let http_manager = HttpSessionManager::new(session_id.clone(), loaded.http_configs.clone());

        let http_server_names = loaded.http_configs.keys().cloned().collect::<Vec<_>>();
        let mut initial_runtime_state =
            build_bootstrap_runtime_state(loaded.has_external_servers(), runtime_servers);
        apply_loading_tool_config(&mut initial_runtime_state);
        if !http_server_names.is_empty() {
            apply_http_connecting(&mut initial_runtime_state, &http_server_names);
        }
        let update_result = self
            .set_runtime_state(&session_id, initial_runtime_state, dispatcher.as_deref())
            .await;
        if update_result.emitted {
            runtime_state_emits += 1;
        }

        if !loaded.http_configs.is_empty() {
            let http_startup_start = Instant::now();
            let mut http_startup_results = start_http_servers_in_parallel(
                &http_manager,
                &loaded.http_configs,
                tool_discovery_timeout,
            )
            .await;
            for startup_result in &mut http_startup_results {
                if let Err(error_message) = &mut startup_result.outcome {
                    *error_message = mask_server_secrets(
                        &loaded.secret_values,
                        &startup_result.server_name,
                        error_message,
                    );
                }
            }
            http_startup_ms = http_startup_start.elapsed().as_millis();
            let update_result = update_runtime_state_store(
                &self.runtime_states,
                &session_id,
                dispatcher.as_deref(),
                |state| {
                    for startup_result in &http_startup_results {
                        match &startup_result.outcome {
                            Ok(()) => {
                                apply_server_discovering(
                                    state,
                                    &startup_result.server_name,
                                    SessionRuntimeTransport::Http,
                                );
                            }
                            Err(error_message) => {
                                apply_server_failed(
                                    state,
                                    &startup_result.server_name,
                                    SessionRuntimeTransport::Http,
                                    error_message.clone(),
                                );
                            }
                        }
                    }
                },
            )
            .await;
            if update_result.emitted {
                runtime_state_emits += 1;
            }

            for startup_result in http_startup_results {
                if let Err(error_message) = startup_result.outcome {
                    log::error!(
                        "Failed to start HTTP server {} for session {}: {}",
                        startup_result.server_name,
                        session_id,
                        error_message
                    );
                }
            }
        }

        let proxy_build_start = Instant::now();
        let proxy = MCPServiceProxy::builder(
            session_id.clone(),
            self.db.clone(),
            self.session_manager.clone(),
            Arc::new(http_manager.clone()),
            Arc::new(stdio_manager.clone()),
        )
        .with_tool_ids(tool_ids)
        .with_mcp_server_ids(mcp_server_ids)
        .build()
        .await?;
        proxy_build_ms = proxy_build_start.elapsed().as_millis();

        let proxy_arc = Arc::new(proxy);
        self.proxies
            .write()
            .await
            .insert(session_id.clone(), proxy_arc.clone());
        self.session_stdio_managers
            .write()
            .await
            .insert(session_id.clone(), stdio_manager.clone());
        self.session_http_managers
            .write()
            .await
            .insert(session_id.clone(), http_manager.clone());
        self.session_server_configs
            .write()
            .await
            .insert(session_id.clone(), loaded.clone());

        let update_result = update_runtime_state_store(
            &self.runtime_states,
            &session_id,
            dispatcher.as_deref(),
            |state| {
                apply_proxy_created(state, loaded.has_external_servers());
            },
        )
        .await;
        if update_result.emitted {
            runtime_state_emits += 1;
        }

        if loaded.has_external_servers() {
            // Kick off discovery under the lock so destroy cannot race between insert and spawn.
            spawn_background_tool_loading(
                self,
                BackgroundDiscoveryPlan {
                    session_id: session_id.clone(),
                    proxy: proxy_arc.clone(),
                    stdio_manager,
                    http_manager,
                    stdio_configs: loaded.stdio_configs,
                    http_configs: loaded.http_configs,
                    server_name_to_id: loaded.server_name_to_id,
                    secret_values: loaded.secret_values,
                    tool_discovery_timeout,
                    dispatcher: dispatcher.clone(),
                },
            )
            .await;
        } else {
            let update_result = self
                .set_runtime_state(
                    &session_id,
                    SessionRuntimeState::builtin_ready(),
                    dispatcher.as_deref(),
                )
                .await;
            if update_result.emitted {
                runtime_state_emits += 1;
            }
        }

        // End single-flight: publish and discovery/builtin_ready kickoff are visible.
        drop(_session_lock);

        log_create_proxy_metrics(&CreateProxyMetrics {
            session_id: &session_id,
            outcome: "created",
            stdio_servers: stdio_server_count,
            http_servers: http_server_count,
            runtime_state_emits,
            total_ms: total_start.elapsed().as_millis(),
            config_load_ms,
            cleanup_ms,
            settings_ms,
            http_startup_ms,
            proxy_build_ms,
        });
        log::info!("Created MCP service proxy for session: {}", session_id);
        Ok(proxy_arc)
    }
}

#[cfg(test)]
mod tests {
    use super::cleanup_session_resources;
    use crate::agent::runtime_state::SessionRuntimeState;

    /// #3519 G1.5: a cleanup followed by a recreate must not restart the
    /// sequence at 1, or the UI can observe a sequence older than one it has
    /// already applied.
    #[tokio::test]
    async fn cleanup_keeps_the_runtime_state_sequence_floor() {
        let _guard = crate::state::lock_test_global_state().await;
        let env = crate::agent::lifecycle::creation::test_support::init_isolated_test_env().await;
        let manager = env.proxy_manager;

        manager.runtime_states.write().await.insert(
            "session-sequence".to_string(),
            SessionRuntimeState {
                sequence: 7,
                ..SessionRuntimeState::default()
            },
        );

        cleanup_session_resources(&manager, "session-sequence").await;

        let states = manager.runtime_states.read().await;
        let retained = states
            .get("session-sequence")
            .expect("the sequence tombstone survives the cleanup");
        assert_eq!(
            retained.sequence, 7,
            "the sequence must not restart at 1 after a cleanup"
        );
    }
}
