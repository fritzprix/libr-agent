use super::lineage::{
    acquire_parent_spawn_guard, lineage_store, remove_lineage, resolve_spawn_lineage,
};
use super::{normalize_explicit_org, resolve_child_session_model_provider, AgentService};
use crate::agent::types::{CreateSessionRequest, CreateSessionResponse, SessionLineageMeta};
use crate::agent::{AgentConfig, AgentSessionManager, ExecutionMode};
use crate::entity::assistant::Model as AssistantModel;
use crate::models::chat::{Message, MessageSource};

impl AgentService {
    /// Create a new session with assistant ID and initial request (Spawn Agent logic)
    pub async fn spawn_agent(
        manager: &AgentSessionManager,
        body: CreateSessionRequest,
    ) -> Result<CreateSessionResponse, String> {
        Self::spawn_agent_with_source(manager, body, Some(MessageSource::AgentTool)).await
    }

    /// Create a new session with assistant ID and initial request, tagging the initial
    /// message with the provided source for transport-specific observability.
    ///
    /// NOTE: HTTP API sessions represent standalone/external agent workflows and do not
    /// support ephemeral execution (i.e. in-memory only) to prevent loss of state
    /// during external tool coordination. Thus, it always instantiates persistent database sessions.
    pub(crate) async fn spawn_agent_with_source(
        manager: &AgentSessionManager,
        body: CreateSessionRequest,
        message_source: Option<MessageSource>,
    ) -> Result<CreateSessionResponse, String> {
        // Reject invalid override before creating DB/active session state.
        if matches!(body.max_input_context, Some(0)) {
            return Err("maxInputContext must be greater than 0".to_string());
        }

        let assistant =
            load_assistant_or_plugin_agent(&body.assistant_id, body.parent_session_id.as_deref())
                .await?;
        let session_id = generate_spawn_session_id();
        let initial_request = body
            .request
            .as_deref()
            .map(str::trim)
            .filter(|request| !request.is_empty())
            .map(str::to_string);
        let session_name = build_session_name(
            body.name.clone(),
            &assistant.name,
            &session_id,
            initial_request.as_deref().unwrap_or(""),
        );
        let explicit_org = normalize_explicit_org(
            body.org_id.clone(),
            body.org_name.clone(),
            body.org_root_session_id.clone(),
        )?;
        let parent_session =
            load_parent_session(manager, body.parent_session_id.as_deref()).await?;
        let (resolved_model, resolved_provider) = resolve_child_session_model_provider(
            body.model.clone(),
            body.provider.clone(),
            parent_session.as_ref(),
        )?;
        let (mut agent_config, assistant_id) = build_agent_config(&assistant)?;
        let (workspace_isolation, docker_config) = Self::prepare_workspace_setup(
            body.workspace_isolation,
            body.docker_config.clone(),
            false,
            body.workspace_path.as_deref(),
            &session_id,
        )
        .await?;
        let has_workspace_override = body.workspace_path.is_some();
        let parent_spawn_guard =
            acquire_parent_spawn_guard(body.parent_session_id.as_deref()).await;
        let lineage_meta =
            match resolve_spawn_lineage(&session_id, &body, explicit_org.as_ref()).await {
                Ok(lineage_meta) => lineage_meta,
                Err(error) => {
                    return handle_spawn_failure(
                        parent_spawn_guard,
                        has_workspace_override,
                        &session_id,
                        error,
                    )
                    .await;
                }
            };
        apply_lineage_to_config(&mut agent_config, &lineage_meta);

        let session = match manager
            .create_session_with_repo(
                std::sync::Arc::new(crate::state::get_session_repository().clone()),
                session_id.clone(),
                session_name,
                resolved_model,
                resolved_provider,
                agent_config,
                workspace_isolation,
                docker_config,
            )
            .await
        {
            Ok(session) => session,
            Err(error) => {
                return handle_spawn_failure(
                    parent_spawn_guard,
                    has_workspace_override,
                    &session_id,
                    error,
                )
                .await;
            }
        };

        // Root sessions get the configured default limits when they are created.
        // Take the stored limits so the response and the cached lineage that
        // children inherit (and fanout checks read) match the session row.
        let mut lineage_meta = lineage_meta;
        lineage_meta.max_depth = session.max_depth;
        lineage_meta.max_fanout = session.max_fanout;

        lineage_store()
            .write()
            .await
            .insert(session_id.clone(), lineage_meta.clone());
        drop(parent_spawn_guard);

        // Resolve execution mode before starting the workflow so the first tool
        // calls are not blocked on Normal-mode approvals.
        // Explicit request wins; otherwise inherit a non-normal parent mode.
        let resolved_mode = if let Some(mode) = body.execution_mode {
            mode
        } else if let Some(parent_id) = lineage_meta.parent_session_id.as_deref() {
            manager.get_execution_mode(parent_id).await
        } else {
            ExecutionMode::Normal
        };

        // Always write through set_execution_mode so active metadata + DB share one path
        // (including explicit `normal` and parent inheritance).
        manager
            .set_execution_mode(&session_id, resolved_mode)
            .await
            .map_err(|e| format!("Failed to set execution mode: {}", e))?;

        let (parent_max_input_context, parent_max_output_tokens) =
            if let Some(parent_id) = lineage_meta.parent_session_id.as_deref() {
                (
                    manager.get_max_input_context_override(parent_id).await,
                    manager.get_max_output_tokens_override(parent_id).await,
                )
            } else {
                (None, None)
            };

        let (resolved_max_input_context, resolved_max_output_tokens) =
            resolve_child_token_overrides(
                body.max_input_context,
                parent_max_input_context,
                parent_max_output_tokens,
            );

        manager
            .set_max_input_context_override(&session_id, resolved_max_input_context)
            .await
            .map_err(|e| format!("Failed to set maxInputContext override: {}", e))?;

        manager
            .set_max_output_tokens_override(&session_id, resolved_max_output_tokens)
            .await
            .map_err(|e| format!("Failed to set maxOutputTokens override: {}", e))?;

        let Some(initial_request) = initial_request else {
            return Ok(CreateSessionResponse {
                id: session.id,
                name: session.name,
                status: crate::repositories::SessionStatus::Idle
                    .as_str()
                    .to_string(),
                parent_session_id: lineage_meta.parent_session_id,
                lineage_id: lineage_meta.lineage_id,
                depth: lineage_meta.depth,
                max_depth: lineage_meta.max_depth,
                max_fanout: lineage_meta.max_fanout,
                org_id: lineage_meta.org_id,
                org_name: lineage_meta.org_name,
                org_root_session_id: lineage_meta.org_root_session_id,
            });
        };

        let initial_message = Message::new_user_message(
            session_id.clone(),
            initial_request,
            message_source,
            assistant_id,
        );

        if let Err(error) = manager
            .start_workflow(session_id.clone(), initial_message)
            .await
        {
            log::error!(
                "Failed to start initial workflow for spawned agent: {}",
                error
            );
            remove_lineage(&session_id).await;

            if let Err(cleanup_err) = manager.delete_session(session_id.clone()).await {
                log::error!(
                    "Failed to clean up spawned session {} after workflow start error: {}",
                    session_id,
                    cleanup_err
                );
            }

            return Err(format!("Failed to start initial workflow: {}", error));
        }

        Ok(CreateSessionResponse {
            id: session.id,
            name: session.name,
            status: crate::repositories::SessionStatus::Busy
                .as_str()
                .to_string(),
            parent_session_id: lineage_meta.parent_session_id,
            lineage_id: lineage_meta.lineage_id,
            depth: lineage_meta.depth,
            max_depth: lineage_meta.max_depth,
            max_fanout: lineage_meta.max_fanout,
            org_id: lineage_meta.org_id,
            org_name: lineage_meta.org_name,
            org_root_session_id: lineage_meta.org_root_session_id,
        })
    }
}

async fn load_assistant(assistant_id: &str) -> Result<AssistantModel, String> {
    use crate::repositories::assistant_repository::AssistantRepository;

    crate::state::get_assistant_repository()
        .get_assistant(assistant_id)
        .await
        .map_err(|e| format!("Failed to fetch assistant: {}", e))?
        .ok_or_else(|| format!("Assistant not found: {}", assistant_id))
}

/// Resolve an assistant id, including plugin-owned ids (#2923).
///
/// `plugin:<source_id>:<agent>` ids resolve in this order:
/// 1. the parent session's session plugin store (session-scope plugin
///    agents shadow the global store, D1/D2), then
/// 2. the global assistant store (a global plugin's synced row, D2).
///
/// The `"Assistant not found:"` error prefix is kept for the MCP spawn
/// handler's guided error mapping.
pub(crate) async fn load_assistant_or_plugin_agent(
    assistant_id: &str,
    parent_session_id: Option<&str>,
) -> Result<AssistantModel, String> {
    use crate::repositories::assistant_repository::AssistantRepository;

    if let Some((source_id, agent)) =
        crate::services::skill_service::parse_plugin_agent_id(assistant_id)
    {
        if let Some(parent_id) = parent_session_id {
            if let Some(model) = crate::services::skill_service::resolve_session_plugin_assistant(
                parent_id, source_id, agent,
            ) {
                return Ok(model);
            }
        }
        if let Some(row) = crate::state::get_assistant_repository()
            .get_assistant(assistant_id)
            .await
            .map_err(|e| format!("Failed to fetch assistant: {e}"))?
        {
            return Ok(row);
        }
        return Err(format!(
            "Assistant not found: {} (plugin agent unavailable: its plugin is not installed for this session)",
            assistant_id
        ));
    }
    load_assistant(assistant_id).await
}

async fn load_parent_session(
    manager: &AgentSessionManager,
    parent_session_id: Option<&str>,
) -> Result<Option<crate::repositories::SessionMetadata>, String> {
    if let Some(parent_id) = parent_session_id {
        let parent_session = manager.get_session(parent_id).await?;
        if parent_session.is_none() {
            return Err(format!("Parent session not found: {}", parent_id));
        }
        Ok(parent_session)
    } else {
        Ok(None)
    }
}

fn build_agent_config(assistant: &AssistantModel) -> Result<(AgentConfig, Option<String>), String> {
    let mut agent_config = AgentConfig::from_json(&assistant.config)
        .map_err(|e| format!("Invalid assistant configuration: {}", e))?;
    agent_config.id = Some(assistant.id.clone());
    agent_config.name = assistant.name.clone();

    let assistant_id = agent_config.id.clone();
    Ok((agent_config, assistant_id))
}

/// Generate a compact session ID: 10-char hex (no prefix).
///
/// Alias of [`crate::utils::session_id::generate_session_id`] — Storage ID == Display ID.
pub fn generate_spawn_session_id() -> String {
    crate::utils::session_id::generate_session_id()
}

fn build_session_name(
    requested_name: Option<String>,
    assistant_name: &str,
    session_id: &str,
    request: &str,
) -> Option<String> {
    requested_name.or_else(|| {
        let short_id = &session_id[session_id.len().saturating_sub(6)..];
        let preview: String = request.chars().take(40).collect();
        let trimmed = preview.trim();
        if trimmed.is_empty() {
            Some(format!("{} #{}", assistant_name, short_id))
        } else {
            Some(format!("{}: {} #{}", assistant_name, trimmed, short_id))
        }
    })
}

fn apply_lineage_to_config(agent_config: &mut AgentConfig, lineage_meta: &SessionLineageMeta) {
    agent_config.parent_session_id = lineage_meta.parent_session_id.clone();
    agent_config.lineage_id = Some(lineage_meta.lineage_id.clone());
    agent_config.depth = Some(lineage_meta.depth);
    agent_config.max_depth = lineage_meta.max_depth;
    agent_config.max_fanout = lineage_meta.max_fanout;
    agent_config.org_id = lineage_meta.org_id.clone();
    agent_config.org_name = lineage_meta.org_name.clone();
    agent_config.org_root_session_id = lineage_meta.org_root_session_id.clone();
}

async fn cleanup_failed_spawn_workspace_registration(session_id: &str) {
    let Ok(session_manager) = crate::session::get_session_manager() else {
        log::warn!(
            "Failed to get session manager while cleaning up workspace override for {}",
            session_id
        );
        return;
    };

    if let Err(error) = session_manager.remove_session(session_id).await {
        log::warn!(
            "Failed to clean up pre-registered workspace override for failed spawned session {}: {}",
            session_id,
            error
        );
    }
}

fn resolve_child_token_overrides(
    request_max_input_context: Option<u64>,
    parent_max_input_context: Option<u64>,
    parent_max_output_tokens: Option<u32>,
) -> (Option<u64>, Option<u32>) {
    (
        request_max_input_context.or(parent_max_input_context),
        parent_max_output_tokens,
    )
}

async fn handle_spawn_failure(
    parent_spawn_guard: Option<tokio::sync::OwnedMutexGuard<()>>,
    has_workspace_override: bool,
    session_id: &str,
    error: String,
) -> Result<CreateSessionResponse, String> {
    drop(parent_spawn_guard);
    if has_workspace_override {
        cleanup_failed_spawn_workspace_registration(session_id).await;
    }
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::resolve_child_token_overrides;

    #[test]
    fn inherits_both_overrides_from_parent() {
        assert_eq!(
            resolve_child_token_overrides(None, Some(64_000), Some(4_096)),
            (Some(64_000), Some(4_096))
        );
    }

    #[test]
    fn request_max_input_context_replaces_parent_while_keeping_output_tokens() {
        assert_eq!(
            resolve_child_token_overrides(Some(32_000), Some(64_000), Some(4_096)),
            (Some(32_000), Some(4_096))
        );
    }

    #[test]
    fn parent_without_overrides_gives_none_for_both() {
        assert_eq!(
            resolve_child_token_overrides(None, None, None),
            (None, None)
        );
    }
}
