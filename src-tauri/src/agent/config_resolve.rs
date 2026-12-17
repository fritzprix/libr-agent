use crate::agent::AgentConfig;
use crate::entity::assistant::Model as AssistantModel;
use crate::mcp::builtin::service_id::BuiltinServiceId;
use crate::repositories::session_repository::SessionMetadata;

/// Resolve the assistant id for a session from the dedicated column.
pub fn extract_assistant_id_from_session(session: &SessionMetadata) -> Option<String> {
    session
        .assistant_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Build assistant-backed config from the assistants table row.
pub fn build_agent_config_from_assistant(
    assistant: &AssistantModel,
) -> Result<AgentConfig, String> {
    let mut config = AgentConfig::from_json(&assistant.config)
        .map_err(|error| format!("Invalid assistant configuration: {}", error))?;
    config.id = Some(assistant.id.clone());
    config.name = assistant.name.clone();
    Ok(config)
}

/// Overlay session lineage and org metadata onto a resolved config.
///
/// Session table columns are authoritative for lineage/org fields.
pub fn apply_session_lineage(config: &mut AgentConfig, session: &SessionMetadata) {
    config.parent_session_id = session
        .parent_session_id
        .clone()
        .or(config.parent_session_id.clone());
    config.lineage_id = session.lineage_id.clone().or(config.lineage_id.clone());
    config.depth = session.depth.or(config.depth);
    config.max_depth = session.max_depth.or(config.max_depth);
    config.max_fanout = session.max_fanout.or(config.max_fanout);
    config.org_id = session.org_id.clone().or(config.org_id.clone());
    config.org_name = session.org_name.clone().or(config.org_name.clone());
    config.org_root_session_id = session
        .org_root_session_id
        .clone()
        .or(config.org_root_session_id.clone());
}

/// Overlay a session-scoped max-output-tokens override onto a resolved config (#3342).
///
/// Mutates only the passed config — never the assistant row or the settings
/// repository. Every request-building path that resolves the config from the
/// assistant row applies this, so a per-run override (headless
/// `--max-output-tokens`) reaches the LLM request.
pub fn apply_session_max_output_tokens_override(
    config: &mut AgentConfig,
    override_tokens: Option<u32>,
) {
    if let Some(tokens) = override_tokens.filter(|value| *value > 0) {
        config.max_tokens = Some(tokens);
    }
}

/// Overlay the persisted per-session tool override (#3518) onto a resolved config.
///
/// Each set field of [`SessionToolOverride`](crate::repositories::session_repository::SessionToolOverride)
/// replaces the assistant's value for this session only; a `None` field leaves the
/// assistant's value untouched and an absent override changes nothing. The assistant
/// row is never mutated.
///
/// Unknown builtin aliases are dropped with a warning instead of failing the request,
/// so a stale or hand-edited override can never brick every request of a session.
///
/// Safety floor: `runtime_allowed_builtin_service_aliases` unconditionally unions
/// `CORE_BUILTIN_SERVICE_ALIASES`, so even `builtin_services: Some(vec![])` keeps all
/// nine core services (`scratchpad`, `workspace`, `agent`, `skills`, `playbook`,
/// `attachments`, `ui`, `tool`, `scheduled_task`) enabled. An override narrows the
/// optional services; it can never lock a session out of `agent`, `workspace`, or `tool`.
///
/// Assistant-less sessions never reach this helper: `resolve_agent_config` rejects them
/// first, and every fallback path (`resolve_session_mcp_bindings`,
/// `load_session_tool_access`, `resolve_tool_ids_for_session`) resolves through it.
/// Per-session tool overrides are therefore a documented no-op for them.
pub fn apply_session_tool_override(config: &mut AgentConfig, session: &SessionMetadata) {
    let Some(override_config) = session.tool_config_override.as_ref() else {
        return;
    };

    if let Some(requested) = override_config.builtin_services.as_ref() {
        let mut aliases: Vec<BuiltinServiceId> = Vec::with_capacity(requested.len());
        for alias in requested {
            match BuiltinServiceId::from_alias(alias) {
                Some(service) if !aliases.contains(&service) => aliases.push(service),
                Some(_) => {}
                None => log::warn!(
                    "Session {} tool override ignores unknown builtin service alias '{}'",
                    session.id,
                    alias
                ),
            }
        }
        config.allowed_built_in_service_aliases = Some(aliases);
    }

    if let Some(server_ids) = override_config.mcp_server_ids.as_ref() {
        config.mcp_server_ids = server_ids.clone();
    }
}

async fn load_assistant_by_id(assistant_id: &str) -> Result<Option<AssistantModel>, String> {
    use crate::repositories::assistant_repository::AssistantRepository;

    crate::state::get_assistant_repository()
        .get_assistant(assistant_id)
        .await
        .map_err(|error| format!("Failed to fetch assistant {}: {}", assistant_id, error))
}

/// Resolve the effective runtime agent config for a session.
///
/// Loads live assistant settings from the assistants table (SSOT) using
/// `sessions.assistant_id`, then overlays session lineage/org columns and the
/// persisted per-session tool override (#3518).
/// Plugin-owned ids (`plugin:<source_id>:<agent>`, #2923) resolve from the
/// parent session's plugin store first, then the global store, so a
/// session-scoped plugin agent survives resume without a global copy (D1).
///
/// This is the single resolution point: every consumer (LLM request building,
/// builtin/external tool gate, `tool` list and verify reports, lazy proxy
/// init, the stable prompt cache key) reads the config from here, so the
/// override applies everywhere without a second implementation.
pub async fn resolve_agent_config(session: &SessionMetadata) -> Result<AgentConfig, String> {
    let assistant_id = extract_assistant_id_from_session(session).ok_or_else(|| {
        format!(
            "Session {} has no assistant_id; start a new session with an assistant",
            session.id
        )
    })?;

    let assistant = load_assistant_or_plugin(&assistant_id, session)
        .await?
        .ok_or_else(|| {
            format!(
                "Assistant {} not found for session {}",
                assistant_id, session.id
            )
        })?;

    let mut config = build_agent_config_from_assistant(&assistant)?;
    apply_session_lineage(&mut config, session);
    apply_session_tool_override(&mut config, session);
    Ok(config)
}

/// Assistant-row lookup for config resolution, with the #2923 plugin-agent
/// fallback. Session-scope plugin agents are synthesized from the parent
/// session's plugin store (spawn wrote no global row for them); global
/// plugin agents are ordinary rows.
async fn load_assistant_or_plugin(
    assistant_id: &str,
    session: &SessionMetadata,
) -> Result<Option<AssistantModel>, String> {
    if let Some((source_id, agent)) =
        crate::services::skill_service::parse_plugin_agent_id(assistant_id)
    {
        if let Some(parent_id) = session.parent_session_id.as_deref() {
            if let Some(model) = crate::services::skill_service::resolve_session_plugin_assistant(
                parent_id, source_id, agent,
            ) {
                return Ok(Some(model));
            }
        }
    }
    load_assistant_by_id(assistant_id).await
}

/// Resolve builtin + external MCP bindings for a session from assistant SSOT.
///
/// External MCP activation must come only from
/// `session.assistant_id → assistants.config.mcpServerIds`. Request payloads must
/// not invent or override that list. Sessions without an assistant get no
/// external MCP servers.
pub async fn resolve_session_mcp_bindings(
    session: &SessionMetadata,
) -> Result<(Vec<String>, Vec<String>), String> {
    match extract_assistant_id_from_session(session) {
        None => {
            log::info!(
                "Session {} has no assistant_id; external MCP servers disabled (SSOT)",
                session.id
            );
            // Keep default builtin set; never invent external MCP from request payload.
            let defaults = AgentConfig::default();
            Ok((
                crate::agent::tools::extract_builtin_tool_ids(&defaults),
                Vec::new(),
            ))
        }
        Some(assistant_id) => {
            let config = resolve_agent_config(session).await?;
            let tool_ids = crate::agent::tools::extract_builtin_tool_ids(&config);
            log::info!(
                "Session {} MCP bindings from assistant {} (SSOT): mcp_server_ids={:?}, builtin_aliases={:?}",
                session.id,
                assistant_id,
                config.mcp_server_ids,
                config.allowed_built_in_service_aliases
            );
            Ok((tool_ids, config.mcp_server_ids))
        }
    }
}

/// Fingerprint assistant-derived stable prompt inputs for cache invalidation.
pub fn stable_prompt_source_key(config: &AgentConfig) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    config.id.hash(&mut hasher);
    config.name.hash(&mut hasher);
    config.system_prompt.hash(&mut hasher);
    config.description.hash(&mut hasher);
    config.max_tokens.hash(&mut hasher);
    config.mcp_server_ids.hash(&mut hasher);
    config.allowed_built_in_service_aliases.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repositories::SessionStatus;

    fn sample_session_metadata(assistant_id: Option<String>) -> SessionMetadata {
        SessionMetadata {
            id: "session-1".to_string(),
            name: Some("Test".to_string()),
            status: SessionStatus::Idle,
            model: "gpt-4".to_string(),
            provider: "openai".to_string(),
            assistant_id,
            parent_session_id: Some("parent-1".to_string()),
            lineage_id: Some("lineage-1".to_string()),
            depth: Some(2),
            max_depth: Some(5),
            max_fanout: Some(3),
            org_id: None,
            org_name: None,
            org_root_session_id: None,
            created_at: 0,
            updated_at: 0,
            last_viewed_at: None,
            last_message_at: None,
            last_attention_at: None,
            last_attention_reason: None,
            is_bookmarked: false,
            execution_mode: crate::execution_mode::ExecutionMode::Normal,
            workspace_override: None,
            workspace_isolation: crate::models::workspace_isolation::WorkspaceIsolationMode::Host,
            docker_config: None,
            docker_container_name: None,
            docker_host_workspace_path: None,
            status_reason: None,
            forked_from: None,
            tool_config_override: None,
        }
    }

    #[test]
    fn extract_assistant_id_reads_column() {
        let session = sample_session_metadata(Some("from-column".to_string()));

        assert_eq!(
            extract_assistant_id_from_session(&session).as_deref(),
            Some("from-column")
        );
    }

    #[test]
    fn extract_assistant_id_none_means_no_external_mcp_ssot() {
        let session = sample_session_metadata(None);
        assert!(extract_assistant_id_from_session(&session).is_none());
    }

    #[test]
    fn apply_session_lineage_prefers_session_columns() {
        let mut config = AgentConfig {
            parent_session_id: Some("blob-parent".to_string()),
            lineage_id: Some("blob-lineage".to_string()),
            depth: Some(0),
            max_depth: Some(1),
            max_fanout: Some(1),
            ..AgentConfig::default()
        };
        let session = sample_session_metadata(None);

        apply_session_lineage(&mut config, &session);

        assert_eq!(config.parent_session_id.as_deref(), Some("parent-1"));
        assert_eq!(config.lineage_id.as_deref(), Some("lineage-1"));
        assert_eq!(config.depth, Some(2));
        assert_eq!(config.max_depth, Some(5));
        assert_eq!(config.max_fanout, Some(3));
    }

    #[test]
    fn stable_prompt_source_key_changes_when_system_prompt_changes() {
        let first = AgentConfig {
            system_prompt: "You are helpful.".to_string(),
            ..Default::default()
        };

        let second = AgentConfig {
            system_prompt: "You are concise.".to_string(),
            ..first.clone()
        };

        assert_ne!(
            stable_prompt_source_key(&first),
            stable_prompt_source_key(&second)
        );
    }

    // #3342: the per-run override replaces the assistant's `max_tokens` on the
    // resolved config; `None` / `Some(0)` leave it untouched.
    #[test]
    fn max_output_tokens_override_replaces_config_value() {
        let mut config = AgentConfig {
            max_tokens: Some(8192),
            ..AgentConfig::default()
        };

        apply_session_max_output_tokens_override(&mut config, Some(32_000));
        assert_eq!(config.max_tokens, Some(32_000));

        apply_session_max_output_tokens_override(&mut config, None);
        assert_eq!(config.max_tokens, Some(32_000));

        apply_session_max_output_tokens_override(&mut config, Some(0));
        assert_eq!(config.max_tokens, Some(32_000));
    }

    // #2923 (D1/D2, gatekeeper G1.3): session resolution of a plugin-owned
    // id must skip a missing or broken session plugin store and fall back
    // to the global row instead of failing resume.
    #[tokio::test]
    async fn plugin_agent_id_falls_back_to_global_row_when_session_store_missing() {
        let _guard = crate::state::lock_test_global_state().await;
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;
        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
        );
        crate::state::get_assistant_repository()
            .create_assistant(
                "plugin:plugin-ee00000000000001:reviewer".to_string(),
                "reviewer".to_string(),
                serde_json::json!({ "systemPrompt": "from global row" }).to_string(),
            )
            .await
            .unwrap();

        // "parent-1" has no session plugin store (and the test data dir has
        // none either): the session-plugin lookup resolves to nothing and
        // resolution falls back to the global row.
        let session =
            sample_session_metadata(Some("plugin:plugin-ee00000000000001:reviewer".to_string()));
        let config = resolve_agent_config(&session)
            .await
            .expect("a missing session plugin must not fail resume");
        assert_eq!(
            config.id.as_deref(),
            Some("plugin:plugin-ee00000000000001:reviewer")
        );
        assert_eq!(config.system_prompt, "from global row");
    }

    use crate::repositories::session_repository::SessionToolOverride;

    // ---- #3518: the persisted per-session tool override ----

    fn session_with_tool_override(
        assistant_id: &str,
        builtin_services: Option<Vec<&str>>,
        mcp_server_ids: Option<Vec<&str>>,
    ) -> SessionMetadata {
        let owned = |values: Option<Vec<&str>>| {
            values.map(|list| list.into_iter().map(str::to_string).collect())
        };
        let mut session = sample_session_metadata(Some(assistant_id.to_string()));
        session.tool_config_override = Some(SessionToolOverride {
            builtin_services: owned(builtin_services),
            mcp_server_ids: owned(mcp_server_ids),
        });
        session
    }

    /// In-memory database with migrations and one assistant row; returns its id.
    async fn init_db_with_assistant(config: serde_json::Value) -> String {
        use crate::repositories::assistant_repository::AssistantRepository;
        use sea_orm_migration::MigratorTrait;

        crate::lifecycle::database::register_sqlite_vec();
        let db = sea_orm::Database::connect("sqlite::memory:")
            .await
            .expect("memory db");
        crate::migration::Migrator::up(&db, None)
            .await
            .expect("migrations");
        crate::state::set_assistant_repository(
            crate::repositories::assistant_repository::SqliteAssistantRepository::new(db),
        );
        let assistant_id = "assistant-tool-config".to_string();
        crate::state::get_assistant_repository()
            .create_assistant(
                assistant_id.clone(),
                "Tool config".to_string(),
                config.to_string(),
            )
            .await
            .expect("assistant row");
        assistant_id
    }

    #[test]
    fn a_session_without_an_override_resolves_unchanged() {
        let mut config = AgentConfig {
            mcp_server_ids: vec!["assistant-server".to_string()],
            allowed_built_in_service_aliases: Some(vec![BuiltinServiceId::Planning]),
            ..AgentConfig::default()
        };
        let session = sample_session_metadata(Some("assistant-1".to_string()));

        apply_session_tool_override(&mut config, &session);

        assert_eq!(config.mcp_server_ids, vec!["assistant-server".to_string()]);
        assert_eq!(
            config.allowed_built_in_service_aliases,
            Some(vec![BuiltinServiceId::Planning])
        );
    }

    #[test]
    fn an_override_replaces_only_the_fields_it_sets() {
        let mut config = AgentConfig {
            mcp_server_ids: vec!["assistant-server".to_string()],
            allowed_built_in_service_aliases: Some(vec![BuiltinServiceId::Planning]),
            ..AgentConfig::default()
        };
        // Unknown aliases are ignored, duplicates collapse, and the unset
        // `mcp_server_ids` field keeps the assistant's value.
        let session = session_with_tool_override(
            "assistant-1",
            Some(vec!["browser", "no_such_service", "browser"]),
            None,
        );

        apply_session_tool_override(&mut config, &session);

        assert_eq!(
            config.allowed_built_in_service_aliases,
            Some(vec![BuiltinServiceId::Browser])
        );
        assert_eq!(config.mcp_server_ids, vec!["assistant-server".to_string()]);
    }

    #[tokio::test]
    async fn resolution_applies_the_override_and_leaves_the_assistant_row_alone() {
        use crate::repositories::assistant_repository::AssistantRepository;

        let _guard = crate::state::lock_test_global_state().await;
        let assistant_id = init_db_with_assistant(serde_json::json!({
            "systemPrompt": "base",
            "mcpServerIds": ["assistant-server"],
            "allowedBuiltInServiceAliases": ["planning"]
        }))
        .await;
        let session = session_with_tool_override(
            &assistant_id,
            Some(vec!["browser"]),
            Some(vec!["session-server"]),
        );

        let config = resolve_agent_config(&session).await.expect("resolve");
        assert_eq!(
            config.allowed_built_in_service_aliases,
            Some(vec![BuiltinServiceId::Browser])
        );
        assert_eq!(config.mcp_server_ids, vec!["session-server".to_string()]);

        // The runtime tool gate and the external binding list follow it.
        let runtime = crate::agent::tools::runtime_allowed_builtin_service_aliases(&config);
        assert!(runtime.contains(&"browser".to_string()), "{runtime:?}");
        assert!(
            !runtime.contains(&"planning".to_string()),
            "an optional service outside the override is dropped: {runtime:?}"
        );
        let (tool_ids, mcp_server_ids) = resolve_session_mcp_bindings(&session)
            .await
            .expect("bindings");
        assert_eq!(mcp_server_ids, vec!["session-server".to_string()]);
        assert!(tool_ids.contains(&"browser".to_string()), "{tool_ids:?}");

        // The assistant row itself is untouched.
        let assistant = crate::state::get_assistant_repository()
            .get_assistant(&assistant_id)
            .await
            .expect("read assistant")
            .expect("assistant row");
        assert!(assistant.config.contains("assistant-server"));
        assert!(assistant.config.contains("planning"));
    }

    #[tokio::test]
    async fn an_empty_override_still_keeps_every_core_service() {
        let _guard = crate::state::lock_test_global_state().await;
        let assistant_id = init_db_with_assistant(serde_json::json!({
            "systemPrompt": "base",
            "allowedBuiltInServiceAliases": ["planning", "browser"]
        }))
        .await;
        let session = session_with_tool_override(&assistant_id, Some(vec![]), None);

        let config = resolve_agent_config(&session).await.expect("resolve");
        let runtime = crate::agent::tools::runtime_allowed_builtin_service_aliases(&config);
        for core in crate::mcp::builtin::service_id::CORE_BUILTIN_SERVICE_ALIASES {
            assert!(
                runtime.contains(&core.to_string()),
                "core service '{core}' must survive an empty override: {runtime:?}"
            );
        }
        assert!(
            !runtime.contains(&"planning".to_string()),
            "optional services stay restricted: {runtime:?}"
        );
    }

    #[tokio::test]
    async fn the_stable_prompt_key_changes_with_the_override() {
        let _guard = crate::state::lock_test_global_state().await;
        let assistant_id =
            init_db_with_assistant(serde_json::json!({ "systemPrompt": "base" })).await;
        let plain = sample_session_metadata(Some(assistant_id.clone()));
        let overridden = session_with_tool_override(&assistant_id, Some(vec!["browser"]), None);

        let base_key =
            stable_prompt_source_key(&resolve_agent_config(&plain).await.expect("resolve"));
        let override_key =
            stable_prompt_source_key(&resolve_agent_config(&overridden).await.expect("resolve"));

        assert_ne!(base_key, override_key);
    }

    #[tokio::test]
    async fn an_assistant_less_session_never_reaches_the_override() {
        let session =
            session_with_tool_override("", Some(vec!["browser"]), Some(vec!["session-server"]));

        // Resolution rejects the session before the overlay runs.
        let error = resolve_agent_config(&session)
            .await
            .expect_err("no assistant");
        assert!(error.contains("no assistant_id"), "{error}");

        // The fallback binding path keeps the default tool set, no override.
        let (tool_ids, mcp_server_ids) = resolve_session_mcp_bindings(&session)
            .await
            .expect("bindings");
        assert!(mcp_server_ids.is_empty());
        assert!(tool_ids.contains(&"agent".to_string()), "{tool_ids:?}");
    }
}
