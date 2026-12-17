use super::super::session_isolation_config::SessionIsolationConfig;
use crate::agent::runtime_state::{
    SessionRuntimeServerState, SessionRuntimeServerStatus, SessionRuntimeTransport,
};
use crate::mcp::secret_templates::{fill_secrets, mask_values, secret_store, FilledConfig};
use crate::mcp::types::{plugin_source_of, PLUGIN_SOURCE_PREFIX};
use crate::mcp::utils::unique_session_server_name;
use crate::repositories::mcp_server_repository::MCPServerRepository;
use crate::services::skill_service::SessionPluginServerConfig;
use crate::state::get_mcp_server_repository;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExistingProxyDisposition {
    /// Nothing changed: keep the existing proxy untouched.
    Reuse,
    /// Only the builtin set changed while the external server set stayed the
    /// same. Rebuild the proxy around the existing external session managers
    /// and tool caches, reuse the still-enabled builtin server instances, and
    /// create instances only for newly enabled builtins (issue #3521).
    RecreateBuiltinsOnly,
    /// The external server set (or a failed config load with a builtin delta)
    /// changed: tear the session down and rebuild everything.
    Recreate,
    /// Config failed to load and the builtin set also changed: nothing safe
    /// to keep, report the error.
    Fail,
}

pub fn decide_existing_proxy_disposition(
    existing_builtin_ids: &[String],
    existing_external_server_names: &[String],
    requested_builtin_ids: &[String],
    requested_external_server_names: &[String],
    config_load_failed: bool,
) -> ExistingProxyDisposition {
    let normalize = |values: &[String]| {
        let mut normalized = values.to_vec();
        normalized.sort();
        normalized.dedup();
        normalized
    };

    let existing_builtin_ids = normalize(existing_builtin_ids);
    let existing_external_server_names = normalize(existing_external_server_names);
    let requested_builtin_ids = normalize(requested_builtin_ids);
    let requested_external_server_names = normalize(requested_external_server_names);

    if config_load_failed {
        if existing_builtin_ids == requested_builtin_ids {
            ExistingProxyDisposition::Reuse
        } else {
            ExistingProxyDisposition::Fail
        }
    } else if existing_builtin_ids == requested_builtin_ids
        && existing_external_server_names == requested_external_server_names
    {
        ExistingProxyDisposition::Reuse
    } else if existing_external_server_names == requested_external_server_names {
        // External servers are untouched: keep their managers, connections and
        // tool caches alive and only swap the builtin servers (issue #3521).
        ExistingProxyDisposition::RecreateBuiltinsOnly
    } else {
        ExistingProxyDisposition::Recreate
    }
}

#[derive(Debug, Clone)]
pub(super) struct LoadedServerConfigs {
    pub(super) stdio_configs: HashMap<String, crate::mcp::types::MCPServerConfig>,
    pub(super) http_configs: HashMap<String, crate::mcp::types::MCPServerConfig>,
    pub(super) server_name_to_id: HashMap<String, String>,
    pub(super) runtime_servers: Vec<SessionRuntimeServerState>,
    pub(super) requested_builtin_ids: Vec<String>,
    pub(super) requested_external_server_names: Vec<String>,
    pub(super) use_external_servers: bool,
    pub(super) config_load_error: Option<String>,
    /// Filled `{{secret:NAME}}` values per session server name, masked in its errors.
    pub(super) secret_values: HashMap<String, Vec<String>>,
}

impl LoadedServerConfigs {
    pub(super) fn has_external_servers(&self) -> bool {
        !self.stdio_configs.is_empty() || !self.http_configs.is_empty()
    }
}

/// Source ids present in one session plugin store (dir discovery). A
/// session install with the same source id shadows the global plugin's
/// MCP servers for that session (#2924). A missing/unreadable store simply
/// shadows nothing.
pub(super) fn session_store_source_ids(session_store: &Path) -> HashSet<String> {
    crate::services::hooks::registry::list_sources_in(session_store)
        .unwrap_or_default()
        .into_iter()
        .map(|record| record.manifest.source_id)
        .collect()
}

/// Whether a plugin-owned global MCP server must be skipped for this
/// session (#2924): a session-scoped install of the same plugin source
/// shadows it, so the plugin's servers load once — from the session store.
pub(super) fn skip_shadowed_plugin_server(
    owner_source: &str,
    shadowed_source_ids: &HashSet<String>,
) -> bool {
    shadowed_source_ids.contains(owner_source)
}

/// Whether a global plugin's MCP servers must not load for this session
/// (#2927): the plugin is installed but disabled, so its servers stay out of
/// every session until it is enabled again.
pub(super) fn skip_disabled_plugin_server(
    owner_source: &str,
    disabled_source_ids: &HashSet<String>,
) -> bool {
    disabled_source_ids.contains(owner_source)
}

pub(super) async fn load_requested_server_configs(
    mcp_server_ids: &[String],
    tool_ids: &[String],
    session_id: &str,
) -> LoadedServerConfigs {
    // #2927: global plugins the user disabled contribute no MCP servers.
    let disabled_source_ids = crate::services::skill_service::disabled_global_plugin_source_ids();
    load_requested_server_configs_excluding_disabled(
        mcp_server_ids,
        tool_ids,
        session_id,
        &disabled_source_ids,
    )
    .await
}

/// [`load_requested_server_configs`] with the disabled-plugin set supplied by
/// the caller: the whole loader runs, only this one input is injected, so a
/// test can drive it against a temporary plugin store instead of the real app
/// data directory (gatekeeper G1.2).
pub(super) async fn load_requested_server_configs_excluding_disabled(
    mcp_server_ids: &[String],
    tool_ids: &[String],
    session_id: &str,
    disabled_source_ids: &HashSet<String>,
) -> LoadedServerConfigs {
    let mut stdio_configs = HashMap::new();
    let mut http_configs = HashMap::new();
    let mut server_name_to_id = HashMap::new();
    let mut secret_values = HashMap::new();
    let mut config_load_error = None;
    let repo = get_mcp_server_repository();
    let use_external_servers = !mcp_server_ids.is_empty();

    match repo.list().await {
        Ok(models) => {
            log::debug!(
                "Loaded {} MCP server configs from DB for session {} (use_external_servers: {}, allowed_ids: {:?})",
                models.len(),
                session_id,
                use_external_servers,
                mcp_server_ids
            );

            if !use_external_servers {
                log::info!(
                    "Session {} has no external MCP servers configured (mcp_server_ids is empty)",
                    session_id
                );
            }

            // #2924: session-scoped plugin servers shadow global sources of
            // the same source_id, so a session never runs a global plugin's
            // servers twice.
            let session_store =
                crate::services::hooks::registry::get_session_plugins_directory(session_id).ok();
            // #2942 S3.2: the store lives in the agent-writable workspace,
            // so MCP-server approval is read only from the out-of-workspace
            // trust records below.
            let session_trust =
                crate::services::hooks::registry::get_session_plugin_trust_dir(session_id).ok();
            let shadowed_source_ids: HashSet<String> = session_store
                .as_ref()
                .map(|dir| session_store_source_ids(dir.as_path()))
                .unwrap_or_default();

            let mut taken_session_names = HashSet::new();
            for model in models {
                // Assistant-bound servers load by ID (SSOT). Plugin-owned
                // servers (#2924) are active for every session that has not
                // shadowed their plugin, regardless of assistant binding.
                let owner = plugin_source_of(&model.config);
                let plugin_owned = owner.is_some();
                let owner_source = owner
                    .as_deref()
                    .and_then(|o| o.strip_prefix(PLUGIN_SOURCE_PREFIX))
                    .unwrap_or_default();
                if plugin_owned && skip_disabled_plugin_server(owner_source, disabled_source_ids) {
                    log::debug!(
                        "Skipping plugin MCP server '{}' (ID: {}) - plugin {} is disabled",
                        model.name,
                        model.id,
                        owner_source
                    );
                    continue;
                }
                if !mcp_server_ids.contains(&model.id) {
                    if !plugin_owned {
                        log::debug!(
                            "Skipping MCP server '{}' (ID: {}) - not in session assistant mcp_server_ids (SSOT)",
                            model.name,
                            model.id
                        );
                        continue;
                    }
                    if skip_shadowed_plugin_server(owner_source, &shadowed_source_ids) {
                        log::debug!(
                            "Skipping plugin MCP server '{}' (ID: {}) - session installs plugin {}",
                            model.name,
                            model.id,
                            owner_source
                        );
                        continue;
                    }
                }

                let parsed =
                    match serde_json::from_str::<crate::mcp::types::MCPServerConfig>(&model.config)
                    {
                        Ok(config) => fill_secrets(secret_store(), &model.id, &config)
                            .await
                            .map(FilledConfig::into_parts),
                        Err(error) => Err(error.to_string()),
                    };
                match parsed {
                    Ok((mut config, values)) => {
                        let raw_name = config.name.unwrap_or_else(|| model.name.clone());
                        let server_name = unique_session_server_name(
                            &raw_name,
                            &model.id,
                            &mut taken_session_names,
                        );
                        if server_name != raw_name {
                            log::info!(
                                "Sanitized MCP server name '{}' → '{}' for session {} (ID: {})",
                                raw_name,
                                server_name,
                                session_id,
                                model.id
                            );
                        }
                        // Session runtime / tool prefix key only — DB row name is left unchanged
                        // so legacy display names with spaces remain intact.
                        config.name = Some(server_name.clone());
                        server_name_to_id.insert(server_name.clone(), model.id.clone());
                        if !values.is_empty() {
                            secret_values.insert(server_name.clone(), values);
                        }

                        log::debug!(
                            "Loading MCP server '{}' (raw: '{}', ID: {}) into session {}",
                            server_name,
                            raw_name,
                            model.id,
                            session_id
                        );

                        match config.transport {
                            crate::mcp::types::TransportConfig::Stdio { .. } => {
                                stdio_configs.insert(server_name, config);
                            }
                            crate::mcp::types::TransportConfig::Http { .. } => {
                                http_configs.insert(server_name, config);
                            }
                        }
                    }
                    Err(error) => {
                        log::warn!(
                            "Failed to load config for MCP server '{}' (ID: {}): {}",
                            model.name,
                            model.id,
                            error
                        );
                    }
                }
            }

            // #2924 (D1): session-scoped plugin servers never enter the global
            // store; load them straight from this session's plugin store with
            // `${CLAUDE_PLUGIN_ROOT}` resolved against each installed root.
            if let Some(store) = session_store.as_ref() {
                for server in crate::services::skill_service::build_session_plugin_server_configs(
                    store,
                    session_id,
                    session_trust.as_deref(),
                    &mut taken_session_names,
                )
                .await
                {
                    let SessionPluginServerConfig {
                        server_name,
                        pseudo_id,
                        config,
                    } = server;
                    // Session plugin entries declare plain env values, not
                    // `{{secret:NAME}}` templates, so no secret fill applies.
                    server_name_to_id.insert(server_name.clone(), pseudo_id);
                    match config.transport {
                        crate::mcp::types::TransportConfig::Stdio { .. } => {
                            stdio_configs.insert(server_name, config);
                        }
                        crate::mcp::types::TransportConfig::Http { .. } => {
                            http_configs.insert(server_name, config);
                        }
                    }
                }
            }

            log::info!(
                "Session {} will connect to {} stdio servers and {} HTTP servers",
                session_id,
                stdio_configs.len(),
                http_configs.len()
            );
        }
        Err(error) => {
            config_load_error = Some(error.to_string());
            log::error!(
                "Failed to fetch MCP server configs from DB for session {}: {}",
                session_id,
                error
            );
        }
    }

    let mut requested_builtin_ids = tool_ids.to_vec();
    requested_builtin_ids.sort();
    requested_builtin_ids.dedup();

    let mut requested_external_server_names = stdio_configs.keys().cloned().collect::<Vec<_>>();
    requested_external_server_names.extend(http_configs.keys().cloned());
    requested_external_server_names.sort();
    requested_external_server_names.dedup();

    let mut runtime_servers = stdio_configs
        .keys()
        .cloned()
        .map(|name| SessionRuntimeServerState {
            name,
            transport: SessionRuntimeTransport::Stdio,
            status: SessionRuntimeServerStatus::NotStarted,
            tool_count: 0,
            error: None,
        })
        .collect::<Vec<_>>();
    runtime_servers.extend(
        http_configs
            .keys()
            .cloned()
            .map(|name| SessionRuntimeServerState {
                name,
                transport: SessionRuntimeTransport::Http,
                status: SessionRuntimeServerStatus::NotStarted,
                tool_count: 0,
                error: None,
            }),
    );

    // #2969: the rmcp transport worker logs the full URL of a failed HTTP
    // connection, which carries the filled secret values. Put them in the
    // global log mask until this session's proxy is destroyed.
    register_session_mcp_log_masks(session_id, &secret_values);

    LoadedServerConfigs {
        stdio_configs,
        http_configs,
        server_name_to_id,
        runtime_servers,
        requested_builtin_ids,
        requested_external_server_names,
        use_external_servers,
        config_load_error,
        secret_values,
    }
}

/// Replace the filled secret values of `server_name` in `text` with `***`.
pub(super) fn mask_server_secrets(
    secret_values: &HashMap<String, Vec<String>>,
    server_name: &str,
    text: &str,
) -> String {
    match secret_values.get(server_name) {
        Some(values) => mask_values(text, values.iter().map(String::as_str)),
        None => text.to_string(),
    }
}

/// #2969: Registers every filled secret value of the session's MCP servers with the
/// logger's global mask, so lines written by code outside LibrAgent (the rmcp
/// transport worker logs the full URL of a failed HTTP connection) cannot leak them.
/// The values hold every form they can take in a URL (raw and percent-encoded), as
/// returned by [`FilledConfig::into_parts`]. Forgotten when the session's proxy is
/// destroyed, and kept apart from the session's shell secrets by the source key.
/// This replaces the session's whole `{session}#mcp` entry, which is correct only
/// because the caller passes the complete set of the session's servers every time:
/// a future partial load must recompute the full set instead of registering a subset.
pub(crate) fn register_session_mcp_log_masks(
    session_id: &str,
    secret_values: &HashMap<String, Vec<String>>,
) {
    let values: Vec<String> = secret_values.values().flatten().cloned().collect();
    crate::mcp::builtin::workspace::persistent_shell::secrets::register_log_secret_values(
        session_id,
        crate::mcp::builtin::workspace::persistent_shell::secrets::MCP_SECRET_MASK_SOURCE,
        &values,
    );
}

pub(super) async fn apply_startup_timeout_settings(
    base_config: SessionIsolationConfig,
) -> SessionIsolationConfig {
    let timeout = crate::models::system_settings::SystemSettings::load_global()
        .await
        .mcp_server_startup_timeout_seconds;
    log::debug!("Applying MCP startup timeout = {}s", timeout);
    base_config.with_startup_timeout(timeout)
}

/// Resolve the effective MCP discovery / Session Ready timeout in seconds
/// (user setting when present, otherwise config default of 30).
pub(super) async fn resolve_startup_timeout_seconds(base_config: &SessionIsolationConfig) -> u64 {
    apply_startup_timeout_settings(base_config.clone())
        .await
        .process_startup_timeout_seconds
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_messages_mask_the_filled_values_of_that_server() {
        let secret_values = HashMap::from([("exa".to_string(), vec!["sk-live-123".to_string()])]);
        let failure = "HTTP connection failed: error sending request for url (https://mcp.exa.ai/mcp?exaApiKey=sk-live-123)";

        let masked = mask_server_secrets(&secret_values, "exa", failure);
        assert!(!masked.contains("sk-live-123"), "{masked}");
        assert!(masked.contains("exaApiKey=***"), "{masked}");

        assert_eq!(
            mask_server_secrets(&secret_values, "other", failure),
            failure
        );
    }

    // #2969: a secret filled into a server URL must never reach the app log.
    // The rmcp transport worker logs the full URL of a failed HTTP connection,
    // so the filled values (raw and percent-encoded) go into the global log
    // mask when the session's server configs are loaded.
    #[tokio::test]
    async fn session_mcp_log_masks_register_both_url_forms_of_a_filled_secret() {
        use crate::mcp::builtin::workspace::persistent_shell::secrets::{
            forget_log_secret_values, mask_log_line, MCP_SECRET_MASK_SOURCE,
        };
        use crate::mcp::secret_templates::{fill_secrets, secret_store};
        use crate::mcp::types::{MCPServerConfig, TransportConfig};

        let server_id = "log-mask-2969-server";
        secret_store()
            .set(server_id, "DEMO_TOKEN", "p@ss word&42")
            .await
            .expect("store secret");
        let config = MCPServerConfig {
            name: Some("demo".to_string()),
            transport: TransportConfig::Http {
                url: "https://api.example.test/mcp?key={{secret:DEMO_TOKEN}}".to_string(),
                protocol_version: "2025-06-18".to_string(),
                session_id: None,
                headers: None,
                enable_sse: None,
                security: None,
            },
            authentication: None,
            metadata: None,
            provenance: None,
        };
        let (filled, values) = fill_secrets(secret_store(), server_id, &config)
            .await
            .expect("fill secret")
            .into_parts();
        let TransportConfig::Http { url, .. } = &filled.transport else {
            panic!("http transport expected");
        };
        assert!(url.contains("p%40ss%20word%2642"), "{url}");

        let session_id = "log-mask-2969-session";
        register_session_mcp_log_masks(session_id, &HashMap::from([("demo".to_string(), values)]));
        let worker_line = format!(
            "Transport channel failed: HTTP request failed with status 404 Not Found for url {url}"
        );
        let masked = mask_log_line(&worker_line);
        assert!(!masked.contains("p@ss"), "{masked}");
        assert!(!masked.contains("p%40ss"), "{masked}");
        assert!(
            masked.contains("404 Not Found"),
            "the failure itself must stay visible: {masked}"
        );

        forget_log_secret_values(session_id, MCP_SECRET_MASK_SOURCE);
        assert_eq!(mask_log_line(&worker_line), worker_line);
    }

    // #2924 (gatekeeper G1.4): a session-scoped install of the same plugin
    // source shadows the global plugin's MCP servers for that session only.
    #[test]
    fn session_store_source_ids_and_shadow_gate() {
        let store = tempfile::tempdir().unwrap();
        let source_id = "plugin-dd00000000000001";
        let root = store.path().join(source_id);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("manifest.json"),
            format!(
                r#"{{"source_url":"u","source_id":"{source_id}","skill_names":[],
                    "hooks":null,"hooks_approved":false,"approval_hashes":{{}},
                    "created_at":0,"mcp_servers":[],"mcp_approved":false}}"#
            ),
        )
        .unwrap();

        let ids = session_store_source_ids(store.path());
        assert_eq!(ids.len(), 1);
        assert!(ids.contains(source_id));

        assert!(skip_shadowed_plugin_server(source_id, &ids));
        assert!(!skip_shadowed_plugin_server("plugin-other", &ids));

        // A missing store shadows nothing.
        let empty = session_store_source_ids(&store.path().join("nope"));
        assert!(empty.is_empty());
        assert!(!skip_shadowed_plugin_server(source_id, &empty));
    }

    // #2927 gatekeeper G1.2: drive the real loader — DB rows, the plugin
    // store scan and the skip decision — and prove a disabled global
    // plugin's MCP server is not loaded while an enabled neighbour still is.
    #[tokio::test]
    async fn disabled_global_plugin_servers_are_not_loaded() {
        use crate::services::hooks::registry::{save_source_in, PluginSourceManifest};
        use sea_orm_migration::MigratorTrait;

        let _guard = crate::state::lock_test_global_state().await;
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_mcp_server_repository(
            crate::repositories::mcp_server_repository::SqliteMCPServerRepository::new(db.clone()),
        );

        let store = tempfile::tempdir().unwrap();
        let kept_id = "plugin-aa00000000000001";
        let dropped_id = "plugin-bb00000000000002";
        for (source_id, enabled) in [(kept_id, true), (dropped_id, false)] {
            save_source_in(
                store.path(),
                PluginSourceManifest {
                    source_url: format!("https://example.com/{source_id}"),
                    source_id: source_id.to_string(),
                    skill_names: vec![],
                    hooks: None,
                    hooks_approved: false,
                    approval_hashes: Default::default(),
                    created_at: 0,
                    hook_files: vec![],
                    inline_hooks: vec![],
                    plugin: None,
                    mcp_servers: vec![],
                    mcp_approved: true,
                    enabled,
                    installed_commit: None,
                },
            )
            .unwrap();
        }

        let repo = crate::state::get_mcp_server_repository();
        for (source_id, name) in [(kept_id, "kept"), (dropped_id, "dropped")] {
            let config = crate::services::skill_service::entry_to_mcp_config_json(
                name,
                &serde_json::json!({ "command": "true" }),
                source_id,
            )
            .unwrap();
            repo.create(name, config).await.unwrap();
        }

        let disabled = crate::services::skill_service::disabled_source_ids_in(store.path());
        assert_eq!(disabled.len(), 1);
        assert!(disabled.contains(dropped_id));

        let loaded = load_requested_server_configs_excluding_disabled(
            &[],
            &[],
            "sess-proxy-test",
            &disabled,
        )
        .await;
        assert!(
            loaded.stdio_configs.contains_key("kept"),
            "an enabled plugin's server still loads: {:?}",
            loaded.stdio_configs.keys().collect::<Vec<_>>()
        );
        assert!(
            !loaded.stdio_configs.contains_key("dropped"),
            "a disabled plugin's server must not load: {:?}",
            loaded.stdio_configs.keys().collect::<Vec<_>>()
        );
        assert_eq!(loaded.stdio_configs.len(), 1);

        // The skip is what removes it: with nothing disabled, both load.
        let loaded = load_requested_server_configs_excluding_disabled(
            &[],
            &[],
            "sess-proxy-test",
            &HashSet::new(),
        )
        .await;
        assert_eq!(loaded.stdio_configs.len(), 2);
    }
}
