use crate::mcp::builtin::tool_description::tool_description;
use crate::mcp::wait_extension::LibragentWaitExtension;
use serde_json::json;

use crate::mcp::utils::schema_builder::*;
use crate::mcp::MCPTool;

pub fn all_tools() -> Vec<MCPTool> {
    vec![
        create_tool(),
        list_tool(),
        update_tool(),
        prepare_teamwork_workspace_tool(),
        create_org_tool(),
        get_org_tool(),
        spawn_session_tool(),
        message_to_session_tool(),
        check_session_tool(),
        compact_session_context_tool(),
        stop_session_tool(),
        delete_session_tool(),
        list_devices_tool(),
    ]
}

fn list_devices_tool() -> MCPTool {
    MCPTool {
        name: "listDevices".to_string(),
        title: Some("List Paired Devices".to_string()),
        description: tool_description(
            "List the devices paired with this one over P2P, with a live online/offline status for each.",
            &[],
            &[
                "Returns each paired device's name, nodeId, platform, and online status.",
                "Pass a device name or nodeId as the `device` argument of agent__spawnSession to run a session on that device; the returned sessionId then has the form <nodeId>@<remoteSessionId>, which agent__checkSession, agent__messageToSession, and agent__stopSession also accept.",
                "Online status is a live reachability probe: a device shown offline may still be running its remote sessions and may come back online later.",
            ],
            &[],
        ),
        input_schema: object_prop(vec![], vec![], None),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn create_tool() -> MCPTool {
    MCPTool {
        name: "createAgent".to_string(),
        title: Some("Create Agent Configuration".to_string()),
        description: tool_description(
            "Create a new named agent configuration (assistant) with system prompt and tool capabilities.",
            &[],
            &[
                "Choose a unique name and optional description.",
                "Set systemPrompt and tool access lists as needed.",
                "Model selection and sampling defaults are controlled by the provider — not here.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                ("name".to_string(), string_prop_required("Unique name for the agent configuration.")),
                ("description".to_string(), string_prop(None, None, Some("Short description of what this agent does. If omitted, the configuration is created without a description."))),
                ("builtinCapabilities".to_string(), array_schema(string_prop(None, None, None), Some("List of optional builtin service aliases to add beyond the always-on core services (e.g. ['planning', 'browser', 'knowledge']). Core services remain enabled even when you pass a restricted list. If omitted (or []), only core services are enabled — list optional aliases explicitly when needed. For org/research members that need browse or MCP access, set this at create time or immediately via agent__updateAgent before spawnSession."))),
                ("externalMcpServers".to_string(), array_schema(string_prop(None, None, None), Some("List of external MCP server IDs to allow for sessions started from this config (e.g. ['github', 'google-search']). If omitted, the configuration leaves external MCP server overrides unset. Prefer IDs from tool__listServers — do not invent server names."))),
                ("systemPrompt".to_string(), string_prop(None, None, Some("The core personality and instructions for the agent. If omitted, no custom system prompt is stored."))),
            ],
            vec!["name".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn list_tool() -> MCPTool {
    MCPTool {
        name: "listAgents".to_string(),
        title: Some("List Agents and Sessions".to_string()),
        description: tool_description(
            "List agent configurations or active delegated sub-agent sessions.",
            &[],
            &[
                "Set type='configs' for assistant definitions or type='sessions' for delegated sessions.",
                "Find configs with query (name, id or description keyword) instead of paging through offset; the default output is a short summary (name, id, description).",
                "Pass device (a device name or nodeId from agent__listDevices) with type='configs' to list the assistants on a paired device instead of this one; the remote device answers with id, name, and description only.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                (
                    "type".to_string(),
                    enum_prop(
                        vec!["configs", "sessions"],
                        "configs",
                        Some("Whether to list agent configurations or delegated sessions."),
                    ),
                ),
                ("device".to_string(), string_prop(None, None, Some("List the agent configurations on a paired device instead of this one: a device name or nodeId from agent__listDevices. Supported with type='configs' only; the remote device answers with id, name, and description (no system prompts). Use a returned id or a unique exact name as the configId of agent__spawnSession(device=...)."))),
                ("query".to_string(), string_prop(None, None, Some("Search term to filter agent configurations by name, id or description. Prefer this over paging with offset. If omitted, no text filtering is applied."))),
                ("verbose".to_string(), {
                    let mut schema = boolean_prop(Some("If true, include capabilities, servers and full descriptions (use with query=<id> to inspect one config). Default is a short summary."));
                    schema.default = Some(json!(false));
                    schema
                }),
                (
                    "limit".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(100),
                        20,
                        Some("Maximum number of items to return."),
                    ),
                ),
                (
                    "offset".to_string(),
                    integer_prop_with_default(
                        Some(0),
                        None,
                        0,
                        Some("Pagination offset (0-based)."),
                    ),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn update_tool() -> MCPTool {
    MCPTool {
        name: "updateAgent".to_string(),
        title: Some("Update Agent Configuration".to_string()),
        description: tool_description(
            "Update an existing agent configuration template (system prompt and tool access). Changes apply to future sessions only — to change the tools of a currently active session use tool__selectTools.",
            &["Configuration ID from agent__listAgents(type='configs')."],
            &[
                "Pass the config id and only the fields to change.",
                "Model selection and sampling defaults are controlled elsewhere — not via this tool.",
                "You cannot update the assistant configuration your current session is already running as.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                (
                    "id".to_string(),
                    string_prop_required("The unique ID of the agent configuration to update."),
                ),
                (
                    "name".to_string(),
                    string_prop(None, None, Some("New name for the agent. If omitted, keep the current name unchanged.")),
                ),
                (
                    "description".to_string(),
                    string_prop(None, None, Some("New description. If omitted, keep the current description unchanged.")),
                ),
                ("builtinCapabilities".to_string(), array_schema(string_prop(None, None, None), Some("Replace the optional builtin service aliases that are added on top of the always-on core services. If omitted, keep the current optional builtin capability list unchanged."))),
                ("externalMcpServers".to_string(), array_schema(string_prop(None, None, None), Some("Replace the allowed external MCP server IDs for future sessions using this config. Does not change tools in currently running sessions — use tool__selectTools for those. If omitted, keep the current external MCP server list unchanged."))),
                (
                    "systemPrompt".to_string(),
                    string_prop(None, None, Some("New system instructions. If omitted, keep the current system prompt unchanged.")),
                ),
            ],
            vec!["id".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn prepare_teamwork_workspace_tool() -> MCPTool {
    MCPTool {
        name: "prepareTeamworkWorkspace".to_string(),
        title: Some("Prepare Teamwork Artifact Directory".to_string()),
        description: tool_description(
            "Create or reuse an app-local teamwork artifact directory for the current governing/root session.",
            &["Caller should be a root or governing session."],
            &[
                "Call once when coordination metadata must live outside the repo workspace.",
                "This only prepares an empty @teamwork/ directory — it does not scaffold files and does not change the session workspace.",
            ],
            &[
                "Do not call agent__prepareTeamworkWorkspace again after success.",
                "Scaffold next with workspace__writeFile under @teamwork/ (agents.md, MISSION.md, ROLES.md, coordination/*, and @teamwork/.libragent/teamwork.json with executionSubstrate.mode=\"org\" and executionSubstrate.orgLineage.intended=true). Do not shell @system-skills/.../init_task_force.py inside Docker attach workspaces.",
                "Only after the org scaffold is complete, call agent__createOrg, then agent__spawnSession for org members.",
            ],
        ),
        input_schema: object_prop(vec![], vec![], None),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn spawn_session_tool() -> MCPTool {
    MCPTool {
        name: "spawnSession".to_string(),
        title: Some("Spawn New Agent Session".to_string()),
        description: tool_description(
            "Spawn a brand-new sub-agent session from an agent configuration template. Use this when no suitable existing session is available or when separate parallel capacity / a distinct workspace binding is needed. To assign tasks to an existing session, reuse it via agent__messageToSession instead.",
            &["Agent configuration ID from agent__listAgents(type='configs')."],
            &[
                "Pass configId (config template ID, NOT a sessionId), complexity (low|normal|high), and a clear task description.",
                "Choose the minimum sufficient complexity so the child uses the cheapest suitable model.",
                "Plain children start in a clean isolated workspace and cannot see caller files. To review or edit caller deliverables, pass workspaceOverride=\"current\" (also \".\" or \"inherit\") or an absolute path. Org children inherit the org root workspace by default.",
                "With fork: true, the child starts from a copy of the caller conversation and shares the caller workspace directory. configId and complexity are then optional: the child inherits the caller assistant and model unless you pass them as overrides. A fork rejects workspaceOverride.",
                "Set waitForResult=true to block until the child finishes (optional timeout, default 3600s).",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                ("configId".to_string(), string_prop_required("Exact agent configuration template ID to use (from agent__listAgents(type='configs')). Do NOT pass a sessionId here — for existing sessions use agent__messageToSession. Do not put the agent name here. Required unless fork is true; with fork true it overrides the child assistant (default: the caller's). With a `device`, the remote device resolves the value as an assistant id or a unique exact assistant name instead (list them with agent__listAgents(type='configs', device=...)).")),
                (
                    "complexity".to_string(),
                    enum_prop_required(
                        vec!["low", "normal", "high"],
                        &format!(
                            "{} With fork: true this is optional: omit it to keep the caller's model.",
                            crate::mcp::builtin::agent::utils::complexity_param_description()
                        ),
                    ),
                ),
                ("fork".to_string(), {
                    let mut schema = boolean_prop(Some("Create the child as a fork of this conversation: the child copies the caller messages (without the unfinished spawnSession tool call), shares the caller workspace directory, and starts with task as its first user message. configId and complexity become optional overrides; workspaceOverride must be omitted. Default is false."));
                    schema.default = Some(json!(false));
                    schema
                }),
                ("workspaceOverride".to_string(), string_prop(None, None, Some("Child workspace binding. Omit for an isolated plain-child workspace (org children still inherit the org root). Use \"current\", \".\", or \"inherit\" to share this session's effective workspace root (see Agent Runtime Identity). Or pass an absolute path to another existing workspace. Not allowed together with fork: true."))),
                ("device".to_string(), string_prop(None, None, Some("Run the session on a paired device instead of this one: a device name or nodeId from agent__listDevices. The result sessionId then has the form <nodeId>@<remoteSessionId>, which agent__checkSession, agent__messageToSession, and agent__stopSession accept. fork is not supported, and workspaceOverride must be an absolute path on the target device. configId may be an assistant id or a unique exact assistant name on that device."))),
                ("waitForResult".to_string(), {
                    let mut schema = boolean_prop(Some("If true, block until the session reaches a terminal result and return that final answer. Uses timeout (default 3600s) as the maximum wait."));
                    schema.default = Some(json!(false));
                    schema
                }),
                (
                    "timeout".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(3600),
                        3600,
                        Some("Maximum seconds to wait when waitForResult is true. Ignored otherwise."),
                    ),
                ),
                ("task".to_string(), string_prop_required("The specific task description for the sub-agent.")),
            ],
            // #3637: `configId` and `complexity` stay required only when
            // `fork` is false or absent; the handler enforces that condition
            // because JSON Schema cannot express it here.
            vec!["task".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn create_org_tool() -> MCPTool {
    MCPTool {
        name: "createOrg".to_string(),
        title: Some("Create Explicit Org".to_string()),
        description: tool_description(
            "Mark the current root session as an explicit org root so its lineage appears in Org view.",
            &["Caller must be a top-level/root session."],
            &[
                "Provide a human-readable org name.",
                "If teamwork scaffold artifacts are missing, follow the tool result guidance.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![(
                "name".to_string(),
                string_prop_required("Human-readable org name to create from the current root session."),
            )],
            vec!["name".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn get_org_tool() -> MCPTool {
    MCPTool {
        name: "getOrg".to_string(),
        title: Some("Get Org Summary".to_string()),
        description: tool_description(
            "Get the current explicit org summary including root session and member sessions.",
            &[],
            &[
                "Omit orgId to use the caller session's org.",
                "Pass orgId when inspecting a specific org.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![(
                "orgId".to_string(),
                string_prop(
                    None,
                    None,
                    Some("Optional explicit org ID. If omitted, uses the caller session's org."),
                ),
            )],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn message_to_session_tool() -> MCPTool {
    MCPTool {
        name: "messageToSession".to_string(),
        title: Some("Delegate Task / Message Existing Session".to_string()),
        description: tool_description(
            "Assign a new task or send follow-up instructions to an existing delegated sub-agent session. Reuse a suitable idle session with the same assistant configuration when possible instead of starting a new session.",
            &["Session ID from agent__spawnSession or agent__listAgents(type='sessions')."],
            &[
                "Pass sessionId (NOT an agent config template ID), complexity (low|normal|high), and the message or task instruction.",
                "Choose the minimum sufficient complexity; if it differs from the session's current model, the session escalates or downgrades before the message is injected.",
                "Use to continue ongoing work, assign new work to an idle matching-role session, or recover a paused or error session.",
                "Set waitForResponse=false to send without blocking.",
                "Set reset=true only when the previous conversation and runtime state should be discarded. This clears messages, planning/compaction state, and pending messages, but does not clean workspace files (defaults to false).",
                "Messages sent to a busy session may be queued until its current work finishes.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                (
                    "sessionId".to_string(),
                    string_prop_required("ID of the target existing sub-agent session. Do NOT pass an agent config template ID here."),
                ),
                (
                    "complexity".to_string(),
                    enum_prop_required(
                        vec!["low", "normal", "high"],
                        crate::mcp::builtin::agent::utils::complexity_param_description(),
                    ),
                ),
                (
                    "message".to_string(),
                    string_prop_required("The message or instruction to send."),
                ),
                (
                    "waitForResponse".to_string(),
                    {
                        let mut schema = boolean_prop(Some("If true (default), block until the child reaches a terminal response after receiving this message."));
                        schema.default = Some(json!(true));
                        schema
                    },
                ),
                (
                    "timeout".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(3600),
                        3600,
                        Some("Maximum seconds to wait when waitForResponse is true. Ignored otherwise."),
                    ),
                ),
                (
                    "reset".to_string(),
                    {
                        let mut schema = boolean_prop(Some("If true, discard the target session's messages, planning/compaction state, pending messages, and runtime state before injecting the new message. This does not clean workspace files and closes the target browser session. Defaults to false."));
                        schema.default = Some(json!(false));
                        schema
                    },
                ),
            ],
            vec![
                "sessionId".to_string(),
                "complexity".to_string(),
                "message".to_string(),
            ],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn check_session_tool() -> MCPTool {
    MCPTool {
        name: "checkSession".to_string(),
        title: Some("Check Session Status".to_string()),
        description: tool_description(
            "Check a sub-agent session status or wait for it to complete.",
            &["Session ID from agent__spawnSession or agent__listAgents(type='sessions')."],
            &[
                "Call with wait=false for a snapshot or wait=true to block until terminal state.",
                "After the status line (before Result), a fenced Metadata block adds identity/routing only (assistant, workspace) — not the child's answer. Session title/name is omitted.",
                "workspace is tagged SHARED with caller or ISOLATED (different from caller). Isolated child files cannot be read by caller via workspace__readFile — rely on Result text or agent__messageToSession.",
                "Paused or error sessions need recovery via agent__messageToSession.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                ("sessionId".to_string(), string_prop_required("ID of the session to check.")),
                ("wait".to_string(), {
                    let mut schema = boolean_prop(Some("If true, block until the session reaches a terminal state."));
                    schema.default = Some(json!(false));
                    schema
                }),
                (
                    "timeout".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(3600),
                        3600,
                        Some("Maximum seconds to wait when `wait` is true. Ignored when `wait` is false."),
                    ),
                ),
            ],
            vec!["sessionId".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: Some(LibragentWaitExtension::check_session()),
    }
}

fn stop_session_tool() -> MCPTool {
    MCPTool {
        name: "stopSession".to_string(),
        title: Some("Stop Agent Session".to_string()),
        description: tool_description(
            "Forcefully terminate an active sub-agent session when a critical problem is confirmed.",
            &["Session ID from agent__checkSession or agent__listAgents(type='sessions')."],
            &[
                "CRITICAL: Do NOT stop a session simply because agent__checkSession or agent__messageToSession timed out. Timeouts only mean the child is busy working.",
                "Always check the child session's current status and latest messages via agent__checkSession(wait=false) to confirm it is actually stuck before stopping.",
                "Use ONLY when there is a confirmed critical error, infinite loop, or the delegation is explicitly no longer needed.",
                "No-op if the session is already non-running.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![(
                "sessionId".to_string(),
                string_prop_required("ID of the session to stop."),
            )],
            vec!["sessionId".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn compact_session_context_tool() -> MCPTool {
    MCPTool {
        name: "compactSessionContext".to_string(),
        title: Some("Compact Another Session Context".to_string()),
        description: tool_description(
            "Force compaction for another delegated session and wait for the compact summary (cross-session only).",
            &["Target must be a delegated session — not the current session."],
            &[
                "Pass the child sessionId.",
                "Wait for compaction to finish (configurable timeout).",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                (
                    "sessionId".to_string(),
                    string_prop_required("ID of the target delegated session to compact. Must not be the current session."),
                ),
                (
                    "timeout".to_string(),
                    integer_prop_with_default(
                        Some(5),
                        Some(300),
                        60,
                        Some("Maximum seconds to wait for the compaction to finish and return the new compact summary."),
                    ),
                ),
            ],
            vec!["sessionId".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn delete_session_tool() -> MCPTool {
    MCPTool {
        name: "deleteSession".to_string(),
        title: Some("Delete Agent Session".to_string()),
        description: tool_description(
            "Permanently delete a delegated descendant session and all its data.",
            &["Session must be a descendant of the current session — self-deletion is not allowed."],
            &[
                "Confirm the session is no longer needed.",
                "Pass the descendant sessionId.",
            ],
            &[],
        ),
        input_schema: object_prop(
            vec![
                ("sessionId".to_string(), string_prop_required("ID of the session to delete.")),
            ],
            vec!["sessionId".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}
