use serde_json::{json, Value};

use super::super::super::utils::{
    build_agent_tool_data, check_session_next_actions, insert_agent_session_id_fields,
    read_complexity, read_required_string, resolve_model_for_complexity,
};
use crate::mcp::builtin::error_guidance::{
    invalid_input_error, missing_agent_config_error, session_id_passed_as_agent_config_error,
    SuccessHint, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::MCPResult;
use crate::models::chat::{Message, MessageSource};
use crate::repositories::{AssistantRepository, SessionRepository};
use crate::services::agent_service::fork::ForkSessionParams;
use crate::services::agent_service::{
    acquire_parent_spawn_guard, lineage_store, remove_lineage, resolve_fork_lineage,
};

use super::super::super::AgentServer;
use super::super::check_session::check_session;
use super::super::devices::remote_spawn;
use super::super::enrichment::format_workspace_status_note;
use super::super::shared::caller_session_not_found_result;
use super::workspace::{
    org_child_inherited_docker_workspace, resolve_spawn_workspace_binding,
    resolve_spawned_workspace_signal,
};

async fn spawn_session_impl(
    server: &AgentServer,
    args: Value,
    caller_session_id: &str,
    tool_name: &str,
) -> Result<MCPResult, String> {
    let wait_for_result = match read_bool_arg(&args, "waitForResult", false, ToolGroup::Agent) {
        Ok(arg) => arg,
        Err(result) => return Ok(result),
    };
    let fork = match read_bool_arg(&args, "fork", false, ToolGroup::Agent) {
        Ok(arg) => arg,
        Err(result) => return Ok(result),
    };

    // A non-string `device` is a caller mistake, not "no device": silently
    // falling back to a local spawn would run the task on the wrong machine
    // (#3661 review S1.2).
    let device = match args.get("device") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_str() {
            Some(text) => Some(text.to_string()),
            None => {
                return Ok(invalid_input_error(
                    "device must be a string: a paired device node id or name; omit it to spawn locally.",
                    ToolGroup::Agent,
                ));
            }
        },
    };
    let result = if let Some(device) = device {
        if fork.value {
            return Ok(invalid_input_error(
                "fork is not supported for a remote device session; drop fork:true or omit the device argument.",
                ToolGroup::Agent,
            ));
        }
        remote_spawn(server, args, caller_session_id, tool_name, &device).await?
    } else if fork.value {
        spawn_fork_inner(
            server,
            args,
            caller_session_id,
            tool_name,
            wait_for_result.value,
        )
        .await?
    } else {
        spawn_session_impl_inner(
            server,
            args,
            caller_session_id,
            tool_name,
            wait_for_result.value,
        )
        .await?
    };
    Ok(wait_for_result.annotate(fork.annotate(result)))
}

async fn spawn_session_impl_inner(
    server: &AgentServer,
    args: Value,
    caller_session_id: &str,
    tool_name: &str,
    wait_for_result: bool,
) -> Result<MCPResult, String> {
    let assistant_id = match read_required_string(&args, "configId") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };
    let task = match read_required_string(&args, "task") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };
    let complexity = match read_complexity(&args) {
        Ok(level) => level,
        Err(result) => return Ok(result),
    };
    let manager = server
        .get_manager()
        .ok_or("AgentSessionManager not available")?;

    let caller_session = match manager.get_session(caller_session_id).await? {
        Some(session) => session,
        None => return Ok(caller_session_not_found_result(caller_session_id)),
    };
    let caller_explicit_org = match (
        caller_session.org_id.clone(),
        caller_session.org_name.clone(),
        caller_session.org_root_session_id.clone(),
    ) {
        (Some(org_id), Some(org_name), Some(org_root_session_id)) => {
            Some((org_id, org_name, org_root_session_id))
        }
        _ => None,
    };

    let explicit_org = caller_explicit_org.clone();
    let mut resolved_model = resolve_model_for_complexity(complexity).await?;

    // #2923: a plugin agent's declared `model` frontmatter overrides the
    // caller's complexity tier. Claude Code tiers (haiku/sonnet/opus) map
    // to LibrAgent complexity tiers; any other declared value means "no
    // mapping" and inherits the parent session model (no override).
    if crate::services::skill_service::is_plugin_agent_id(&assistant_id) {
        if let Some(declared) = crate::services::skill_service::declared_plugin_agent_model(
            &assistant_id,
            Some(caller_session_id),
        )
        .await
        {
            match crate::services::skill_service::plugin_model_to_complexity(&declared) {
                Some(tier) => resolved_model = resolve_model_for_complexity(tier).await?,
                None => resolved_model = None,
            }
        }
    }
    let requested_workspace_override = args
        .get("workspaceOverride")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let workspace_override_set = requested_workspace_override.is_some();

    let session_manager = crate::session::get_session_manager()?;
    let caller_workspace = session_manager.get_session_workspace_dir_by_id(caller_session_id);
    let org_root_workspace = explicit_org.as_ref().map(|(_, _, org_root_session_id)| {
        session_manager.get_session_workspace_dir_by_id(org_root_session_id)
    });
    let effective_workspace_path = resolve_spawn_workspace_binding(
        requested_workspace_override.as_deref(),
        &caller_workspace,
        org_root_workspace.as_deref(),
    )
    .map(|path| path.to_string_lossy().into_owned());

    // When complexity mapping has no override, omit model/provider so the
    // existing parent-inheritance → preferredModel chain stays zero-breaking.
    let mut body_json = json!({
        "parentSessionId": caller_session_id,
        "assistantId": assistant_id.clone(),
        "request": task.clone(),
        "workspacePath": effective_workspace_path.as_deref(),
        "orgId": explicit_org.as_ref().map(|(org_id, _, _)| org_id.as_str()),
        "orgName": explicit_org.as_ref().map(|(_, org_name, _)| org_name.as_str()),
        "orgRootSessionId": explicit_org
            .as_ref()
            .map(|(_, _, org_root_session_id)| org_root_session_id.as_str()),
    });
    if let Some(resolved) = resolved_model.as_ref() {
        body_json["model"] = Value::String(resolved.model.clone());
        body_json["provider"] = Value::String(resolved.provider.clone());
    }

    // Org children share the org-root host workspace; also inherit Docker attach
    // so Harbor attach trials write into the same container FS as the root.
    if let Some((_, _, org_root_session_id)) = explicit_org.as_ref() {
        let org_root_session = if caller_session.id == *org_root_session_id {
            Some(caller_session.clone())
        } else {
            manager.get_session(org_root_session_id).await?
        };
        if let Some((mode, docker_config)) = org_root_session
            .as_ref()
            .and_then(org_child_inherited_docker_workspace)
        {
            body_json["workspaceIsolation"] = serde_json::to_value(mode)
                .map_err(|e| format!("Failed to serialize inherited workspaceIsolation: {e}"))?;
            body_json["dockerConfig"] = serde_json::to_value(docker_config)
                .map_err(|e| format!("Failed to serialize inherited dockerConfig: {e}"))?;
        }
    }

    let body: crate::agent::types::CreateSessionRequest = serde_json::from_value(body_json)
        .map_err(|e| format!("Invalid arguments for {}: {}", tool_name, e))?;

    let response = match crate::services::AgentService::spawn_agent(manager, body).await {
        Ok(res) => res,
        Err(err) if err.contains("Assistant not found:") => {
            return Ok(assistant_not_found_result(caller_session_id, &assistant_id).await);
        }
        Err(err) => return Err(err),
    };

    let session_id = response.id;
    let display_id = crate::utils::session_id::display_session_id(&session_id);

    if wait_for_result {
        let mut check_args = json!({ "sessionId": session_id, "wait": true });
        if let Some(timeout) = args.get("timeout") {
            check_args["timeout"] = timeout.clone();
        }
        return check_session(server, check_args, caller_session_id).await;
    }

    let (workspace_display, workspace_relation) =
        resolve_spawned_workspace_signal(caller_session_id, &session_id, effective_workspace_path);
    let workspace_note = match (workspace_display.as_deref(), workspace_relation) {
        (Some(path), Some(relation)) => format_workspace_status_note(path, relation),
        _ => String::new(),
    };
    let hint = if let Some(org_name) = response.org_name.clone() {
        SuccessHint::new(
            format!(
                "Session started successfully (ID: {}, org: {}).{}",
                display_id, org_name, workspace_note
            ),
            vec![format!(
                "Use agent__checkSession(\"{}\", wait=true) to wait for the answer.",
                display_id
            )],
        )
    } else {
        SuccessHint::new(
            format!(
                "Session started successfully (ID: {}).{}",
                display_id, workspace_note
            ),
            vec![format!(
                "Use agent__checkSession(\"{}\", wait=true) to wait for the answer.",
                display_id
            )],
        )
    };
    let message = hint.message.clone();
    let mut response_data = build_agent_tool_data(
        tool_name,
        "session",
        Some(&display_id),
        &message,
        "pending",
        check_session_next_actions(&session_id),
    );
    insert_agent_session_id_fields(&mut response_data, &session_id);
    response_data.insert("status".to_string(), Value::String("started".to_string()));
    response_data.insert(
        "assistantId".to_string(),
        Value::String(assistant_id.clone()),
    );
    response_data.insert("task".to_string(), Value::String(task.clone()));
    response_data.insert(
        "complexity".to_string(),
        Value::String(complexity.to_string()),
    );
    if let Some(resolved) = resolved_model.as_ref() {
        response_data.insert("model".to_string(), Value::String(resolved.model.clone()));
        response_data.insert(
            "provider".to_string(),
            Value::String(resolved.provider.clone()),
        );
    }
    response_data.insert(
        "workspaceOverride".to_string(),
        Value::Bool(workspace_override_set),
    );
    if let Some(workspace_path) = workspace_display {
        response_data.insert("workspacePath".to_string(), Value::String(workspace_path));
    }
    if let Some(relation) = workspace_relation {
        response_data.insert(
            "workspaceRelation".to_string(),
            Value::String(relation.as_str().to_string()),
        );
    }

    // Human card identity: prefer assistant display name over session id.
    {
        match crate::state::get_assistant_repository()
            .get_assistant(&assistant_id)
            .await
        {
            Ok(Some(assistant)) => {
                response_data.insert("assistantName".to_string(), Value::String(assistant.name));
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!(
                    "agent__spawnSession: failed to resolve assistantName for {}: {}",
                    assistant_id,
                    error
                );
            }
        }
    }

    Ok(hint.to_mcp_result_with_data(Some(Value::Object(response_data))))
}

/// Guided error for a `configId` that does not resolve to an assistant: a
/// session id passed as a config id gets its own guidance. Shared by the
/// normal spawn and fork paths (#3637).
async fn assistant_not_found_result(caller_session_id: &str, requested_id: &str) -> MCPResult {
    let is_session_id = caller_session_id == requested_id
        || matches!(
            crate::state::get_session_repository()
                .get_session(requested_id)
                .await,
            Ok(Some(_))
        );

    if is_session_id {
        session_id_passed_as_agent_config_error(requested_id)
    } else {
        missing_agent_config_error(requested_id)
    }
}

/// #3637: the `fork: true` path of `agent__spawnSession`.
///
/// The child is a fork of the caller conversation (`AgentService::fork_session`,
/// #3636): it copies the caller messages without the unfinished spawnSession
/// tool call, shares the caller workspace directory, and starts with `task` as
/// its first user message. `configId`/`complexity` are optional overrides; when
/// absent the child keeps the caller's assistant, model, provider, and tool
/// config override. `workspaceOverride` is rejected: a fork always shares the
/// caller workspace.
async fn spawn_fork_inner(
    server: &AgentServer,
    args: Value,
    caller_session_id: &str,
    tool_name: &str,
    wait_for_result: bool,
) -> Result<MCPResult, String> {
    let task = match read_required_string(&args, "task") {
        Ok(value) => value,
        Err(result) => return Ok(result),
    };
    let manager = server
        .get_manager()
        .ok_or("AgentSessionManager not available")?;

    let caller_session = match manager.get_session(caller_session_id).await? {
        Some(session) => session,
        None => return Ok(caller_session_not_found_result(caller_session_id)),
    };

    // A fork always shares the caller workspace; an override contradicts that.
    if args
        .get("workspaceOverride")
        .is_some_and(|value| !value.is_null())
    {
        return Ok(invalid_input_error(
            "workspaceOverride cannot be combined with fork: true — a fork always shares the caller workspace directory. Omit workspaceOverride to fork.",
            ToolGroup::Agent,
        ));
    }

    // `configId` and `complexity` are optional overrides on the fork path.
    let config_override: Option<String> = match args.get("configId") {
        None | Some(Value::Null) => None,
        Some(_) => match read_required_string(&args, "configId") {
            Ok(value) => Some(value),
            Err(result) => return Ok(result),
        },
    };
    let complexity_override: Option<&'static str> = match args.get("complexity") {
        None | Some(Value::Null) => None,
        Some(_) => match read_complexity(&args) {
            Ok(level) => Some(level),
            Err(result) => return Ok(result),
        },
    };

    // Validate the config override before creating the fork row, with the
    // same guided errors the normal spawn path produces.
    if let Some(config_id) = config_override.as_deref() {
        match crate::services::agent_service::spawn::load_assistant_or_plugin_agent(
            config_id,
            Some(caller_session_id),
        )
        .await
        {
            Ok(_) => {}
            Err(err) if err.contains("Assistant not found:") => {
                return Ok(assistant_not_found_result(caller_session_id, config_id).await);
            }
            Err(err) => return Err(err),
        }
    }

    // Same #2923 rule as the normal path: a plugin agent's declared model
    // overrides the complexity tier; an unmapped declaration inherits.
    let mut resolved_model = match complexity_override {
        Some(level) => resolve_model_for_complexity(level).await?,
        None => None,
    };
    if let Some(config_id) = config_override.as_deref() {
        if crate::services::skill_service::is_plugin_agent_id(config_id) {
            if let Some(declared) = crate::services::skill_service::declared_plugin_agent_model(
                config_id,
                Some(caller_session_id),
            )
            .await
            {
                match crate::services::skill_service::plugin_model_to_complexity(&declared) {
                    Some(tier) => resolved_model = resolve_model_for_complexity(tier).await?,
                    None => resolved_model = None,
                }
            }
        }
    }

    // #3655 G1.1: a fork is a child of the caller, so it goes through the
    // same lineage guards as a normal spawn: the parent spawn lock, then the
    // inherited depth/fanout limits. Rejection returns a guided error before
    // any row is created.
    let parent_spawn_guard = acquire_parent_spawn_guard(Some(caller_session_id)).await;
    let lineage_meta = match resolve_fork_lineage(caller_session_id).await {
        Ok(meta) => meta,
        Err(error) => {
            return Ok(invalid_input_error(
                &format!("Cannot fork: {error}"),
                ToolGroup::Agent,
            ));
        }
    };

    // Fork the caller conversation: parent = caller, no up_to_message_id, so
    // every caller message is copied except the unfinished tool call, and the
    // planning rows plus the tool config override come along.
    let new_id = crate::services::AgentService::fork_session(ForkSessionParams {
        source_session_id: caller_session_id.to_string(),
        up_to_message_id: None,
        parent_session_id: Some(caller_session_id.to_string()),
        name: None,
    })
    .await?;

    // Apply the optional overrides to the fork row before its workflow starts:
    // the runtime resolves the assistant config from sessions.assistant_id and
    // model/provider from the session row. Absent overrides keep the caller's
    // values, which fork_session already cloned.
    if config_override.is_some() || resolved_model.is_some() {
        manager
            .update_session_config(
                new_id.clone(),
                resolved_model.as_ref().map(|model| model.model.clone()),
                resolved_model.as_ref().map(|model| model.provider.clone()),
                config_override.clone(),
                None,
                "sdk",
            )
            .await?;
    }

    // Cache the child lineage under the parent spawn lock, then refresh the
    // sidebar session list the way the normal spawn path does after creating
    // the row (#3655 G1.1 cache + G1.2 event).
    lineage_store()
        .write()
        .await
        .insert(new_id.clone(), lineage_meta);
    drop(parent_spawn_guard);
    crate::agent::events::emit_resource_updated("session", "create", Some(new_id.clone()));

    let effective_assistant_id = config_override
        .clone()
        .or_else(|| caller_session.assistant_id.clone());

    // Start the forked child with `task` as its first user message, the way
    // spawn_agent starts a new child.
    let initial_message = Message::new_user_message(
        new_id.clone(),
        task.clone(),
        Some(MessageSource::AgentTool),
        effective_assistant_id.clone(),
    );
    if let Err(error) = manager
        .start_workflow(new_id.clone(), initial_message)
        .await
    {
        log::error!("Failed to start the forked session workflow: {}", error);
        if let Err(cleanup_err) = manager.delete_session(new_id.clone()).await {
            log::error!(
                "Failed to clean up fork session {} after workflow start error: {}",
                new_id,
                cleanup_err
            );
        }
        remove_lineage(&new_id).await;
        return Err(format!("Failed to start initial workflow: {}", error));
    }

    let display_id = crate::utils::session_id::display_session_id(&new_id);

    if wait_for_result {
        let mut check_args = json!({ "sessionId": new_id, "wait": true });
        if let Some(timeout) = args.get("timeout") {
            check_args["timeout"] = timeout.clone();
        }
        return check_session(server, check_args, caller_session_id).await;
    }

    let (workspace_display, workspace_relation) =
        resolve_spawned_workspace_signal(caller_session_id, &new_id, None);
    let workspace_note = match (workspace_display.as_deref(), workspace_relation) {
        (Some(path), Some(relation)) => format_workspace_status_note(path, relation),
        _ => String::new(),
    };
    let message = match caller_session.org_name.as_deref() {
        Some(org_name) => format!(
            "Forked session started successfully (ID: {}, org: {}).{}",
            display_id, org_name, workspace_note
        ),
        None => format!(
            "Forked session started successfully (ID: {}).{}",
            display_id, workspace_note
        ),
    };
    let hint = SuccessHint::new(
        message.clone(),
        vec![format!(
            "Use agent__checkSession(\"{}\", wait=true) to wait for the answer.",
            display_id
        )],
    );
    let mut response_data = build_agent_tool_data(
        tool_name,
        "session",
        Some(&display_id),
        &message,
        "pending",
        check_session_next_actions(&new_id),
    );
    insert_agent_session_id_fields(&mut response_data, &new_id);
    response_data.insert("status".to_string(), Value::String("started".to_string()));
    response_data.insert("fork".to_string(), Value::Bool(true));
    if let Some(assistant_id) = effective_assistant_id.as_deref() {
        response_data.insert(
            "assistantId".to_string(),
            Value::String(assistant_id.to_string()),
        );
    }
    response_data.insert("task".to_string(), Value::String(task.clone()));
    if let Some(level) = complexity_override {
        response_data.insert("complexity".to_string(), Value::String(level.to_string()));
    }
    if let Some(resolved) = resolved_model.as_ref() {
        response_data.insert("model".to_string(), Value::String(resolved.model.clone()));
        response_data.insert(
            "provider".to_string(),
            Value::String(resolved.provider.clone()),
        );
    }
    response_data.insert("workspaceOverride".to_string(), Value::Bool(false));
    if let Some(workspace_path) = workspace_display {
        response_data.insert("workspacePath".to_string(), Value::String(workspace_path));
    }
    if let Some(relation) = workspace_relation {
        response_data.insert(
            "workspaceRelation".to_string(),
            Value::String(relation.as_str().to_string()),
        );
    }

    // Human card identity: prefer assistant display name over session id.
    if let Some(assistant_id) = effective_assistant_id.as_deref() {
        match crate::state::get_assistant_repository()
            .get_assistant(assistant_id)
            .await
        {
            Ok(Some(assistant)) => {
                response_data.insert("assistantName".to_string(), Value::String(assistant.name));
            }
            Ok(None) => {}
            Err(error) => {
                log::warn!(
                    "agent__spawnSession: failed to resolve assistantName for {}: {}",
                    assistant_id,
                    error
                );
            }
        }
    }

    Ok(hint.to_mcp_result_with_data(Some(Value::Object(response_data))))
}

/// spawnSession handler.
pub async fn spawn_session(
    server: &AgentServer,
    args: Value,
    caller_session_id: &str,
) -> Result<MCPResult, String> {
    spawn_session_impl(server, args, caller_session_id, "spawnSession").await
}
