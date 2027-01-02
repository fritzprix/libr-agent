//! Device tools and remote session routing (#3661).
//!
//! `listDevices` reports the paired devices with a live reachability probe,
//! and the `<nodeId>@<remoteSessionId>` reference lets spawn/check/message/stop
//! run against a session on a paired device through the remote Session API
//! client (#3659). Local session IDs are 10 hex characters and never contain
//! `@` (`utils/session_id.rs`), so the reference form cannot collide.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::super::utils::{
    build_agent_tool_data, is_wait_complete_status, latest_session_output, read_complexity,
    read_required_string, resolve_model_for_complexity, session_output_is_missing,
};
use super::is_inherit_workspace_override;
use crate::agent::types::CreateSessionRequest;
use crate::entity::known_peer;
use crate::mcp::builtin::error_guidance::{
    guided_error, invalid_input_error, ErrorCategory, SuccessHint, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::MCPResult;
use crate::p2p::remote_session::client::{RemoteCallError, RemoteSessionClient};
use crate::repositories::known_peers_repository::{
    KnownPeersRepository, SqliteKnownPeersRepository,
};
use crate::state;

use super::super::AgentServer;
use super::check_session::check_session;

/// Poll interval for a remote `wait=true` status check (#3661).
const REMOTE_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// How a `sessionId` argument should be routed (#3661).
#[derive(Debug)]
pub(crate) enum SessionRefRoute<'a> {
    /// A local session reference.
    Local,
    /// `<nodeId>@<remoteSessionId>` — run the operation on a paired device.
    Remote(&'a str, &'a str),
    /// Contains `@` but is not a usable remote reference.
    Malformed,
}

/// Classifies a `sessionId` argument (#3661). Local session IDs never contain
/// `@`, so any `@` means the caller intends a remote session.
pub(crate) fn route_session_ref(session_ref: &str) -> SessionRefRoute<'_> {
    let mut parts = session_ref.split('@');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), None, None) => SessionRefRoute::Local,
        (Some(node_id), Some(remote_id), None) if !node_id.is_empty() && !remote_id.is_empty() => {
            SessionRefRoute::Remote(node_id, remote_id)
        }
        _ => SessionRefRoute::Malformed,
    }
}

/// The malformed-reference error result for a `sessionId` that contains `@`
/// but is not a usable `<nodeId>@<remoteSessionId>` reference (#3661).
pub(crate) fn malformed_session_ref_error(session_ref: &str) -> MCPResult {
    invalid_input_error(
        &format!(
            "sessionId '{session_ref}' is malformed; a remote session reference looks like <nodeId>@<sessionId>, as returned by agent__spawnSession with a device argument."
        ),
        ToolGroup::Agent,
    )
}

/// Resolves the `device` argument — a node ID or a unique device name — to a
/// paired device (#3661). An exact node ID wins; otherwise the name must
/// match exactly one paired device.
pub(crate) fn resolve_device_node(
    peers: &[known_peer::Model],
    device: &str,
) -> Result<known_peer::Model, String> {
    if let Some(peer) = peers.iter().find(|peer| peer.node_id == device) {
        return Ok(peer.clone());
    }
    let matches: Vec<&known_peer::Model> =
        peers.iter().filter(|peer| peer.name == device).collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => Err(format!(
            "No paired device matches '{device}'. Use agent__listDevices to see the paired devices."
        )),
        count => Err(format!(
            "Device name '{device}' matches {count} paired devices; pass the nodeId from agent__listDevices instead."
        )),
    }
}

fn peers_repo(server: &AgentServer) -> SqliteKnownPeersRepository {
    SqliteKnownPeersRepository::new(server.get_db().clone())
}

/// Absolute-path test that follows the target device's OS (#3661 review
/// G1.3): Windows peers accept drive (`C:\repo`, `C:/repo`) and UNC
/// (`\\server\share`) paths, Unix peers need a leading `/`. A caller-OS
/// `Path::is_absolute()` would reject valid target paths across OSes.
pub(super) fn is_absolute_for_platform(path: &str, platform: &str) -> bool {
    if platform.eq_ignore_ascii_case("windows") {
        let bytes = path.as_bytes();
        (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/'))
            || path.starts_with("\\\\")
    } else {
        path.starts_with('/')
    }
}

/// The paired device for a remote session reference's node ID, or the error
/// result to return when the node is not paired (#3661).
async fn paired_device(
    server: &AgentServer,
    node_id: &str,
) -> Result<known_peer::Model, MCPResult> {
    match peers_repo(server).get(node_id).await {
        Ok(Some(peer)) => Ok(peer),
        Ok(None) => Err(guided_error(
            ErrorCategory::InvalidInput,
            format!(
                "Device '{node_id}' is not paired with this device. Use agent__listDevices to see the paired devices."
            ),
            ToolGroup::Agent,
        )
        .to_mcp_result()),
        Err(error) => Err(guided_error(
            ErrorCategory::InternalError,
            format!("Failed to load paired devices: {error}"),
            ToolGroup::Agent,
        )
        .to_mcp_result()),
    }
}

/// The remote Session API client over the running P2P service, or the error
/// result when the service is not running (#3661). `pub(crate)` so the
/// config-list device path (#3887) reuses the same gate.
pub(crate) fn remote_client() -> Result<RemoteSessionClient, MCPResult> {
    match state::try_get_p2p_service() {
        Some(service) => Ok(service.remote_client()),
        None => Err(guided_error(
            ErrorCategory::InvalidState,
            "The P2P device service is not running on this device, so remote device sessions are unavailable.",
            ToolGroup::Agent,
        )
        .guidance(vec!["Restart the app and try again.".to_string()])
        .to_mcp_result()),
    }
}

/// Turns a remote call failure into the tool error result (#3661). An offline
/// device keeps its sessions running, so the message says so. `pub(crate)` so
/// the config-list device path (#3887) maps refusals the same way.
pub(crate) fn remote_call_error_result(
    tool_name: &str,
    device: &str,
    error: RemoteCallError,
) -> MCPResult {
    let message = remote_call_error_message(tool_name, device, &error);
    guided_error(ErrorCategory::InvalidState, message, ToolGroup::Agent).to_mcp_result()
}

/// The user-facing message of a remote call failure (#3661).
fn remote_call_error_message(tool_name: &str, device: &str, error: &RemoteCallError) -> String {
    match error {
        RemoteCallError::ConnectionLost(reason) => format!(
            "Device '{device}' appears offline ({reason}). The remote session may still be running on that device; retry once it is reachable again."
        ),
        RemoteCallError::PeerNotFound(node) => {
            format!("Device '{node}' is no longer paired with this device.")
        }
        RemoteCallError::Refused { code, message } => {
            format!("Device '{device}' refused the {tool_name} request ({code}): {message}")
        }
        RemoteCallError::BackendError(message) => {
            format!("Remote {tool_name} failed on device '{device}': {message}")
        }
        RemoteCallError::Protocol(reason) => format!(
            "Device '{device}' returned an invalid response for {tool_name}: {reason}"
        ),
    }
}

/// `listDevices`: every paired device with name, node ID, platform, and a
/// live online/offline probe (#3661).
pub async fn list_devices(server: &AgentServer, _args: Value) -> Result<MCPResult, String> {
    let peers = peers_repo(server)
        .list()
        .await
        .map_err(|error| format!("Failed to list paired devices: {error}"))?;
    let service = state::try_get_p2p_service();
    let mut devices = Vec::with_capacity(peers.len());
    let mut rows = String::new();
    for peer in &peers {
        // Without the running service there is no endpoint to probe with;
        // every device reports offline rather than failing the whole call.
        let online = match service {
            Some(service) => service.reachable(&peer.node_id).await.unwrap_or(false),
            None => false,
        };
        devices.push(json!({
            "nodeId": peer.node_id,
            "name": peer.name,
            "platform": peer.platform,
            "online": online,
        }));
        // The model reads the visible text, not `structured_content`, so the
        // details this tool promises (name, nodeId, platform, online status)
        // must be rendered here as well (#3887).
        rows.push_str(&format!(
            "| {} | `{}` | {} | {} |\n",
            peer.name.replace('|', "\\|"),
            peer.node_id.replace('|', "\\|"),
            peer.platform.replace('|', "\\|"),
            if online { "online" } else { "offline" }
        ));
    }
    let message = if devices.is_empty() {
        "No paired devices. Pair a device in the app's Devices tab, then use its name or nodeId as the device argument of agent__spawnSession.".to_string()
    } else {
        format!(
            "{} paired device(s).\n\n| Name | Node ID | Platform | Status |\n|---|---|---|---|\n{}",
            devices.len(),
            rows
        )
    };
    let mut data =
        build_agent_tool_data("listDevices", "device_list", None, &message, "ok", vec![]);
    data.insert("devices".to_string(), Value::Array(devices));
    Ok(SuccessHint::new(message, vec![]).to_mcp_result_with_data(Some(Value::Object(data))))
}

/// `spawnSession` with a `device` argument: create the session on the paired
/// device through the remote Session API and return the
/// `<nodeId>@<remoteSessionId>` reference (#3661).
pub async fn remote_spawn(
    server: &AgentServer,
    args: Value,
    caller_session_id: &str,
    tool_name: &str,
    device: &str,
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
    let wait_for_result = match read_bool_arg(&args, "waitForResult", false, ToolGroup::Agent) {
        Ok(arg) => arg,
        Err(result) => return Ok(result),
    };

    let peers = peers_repo(server)
        .list()
        .await
        .map_err(|error| format!("Failed to list paired devices: {error}"))?;
    let peer = match resolve_device_node(&peers, device) {
        Ok(peer) => peer,
        Err(message) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, message, ToolGroup::Agent)
                    .to_mcp_result(),
            );
        }
    };

    // workspaceOverride only makes sense as an absolute path on the target
    // device; "current"/"."/"inherit" name a directory on the caller device.
    // The absolute check follows the target's OS so cross-OS delegation
    // works (#3661 review G1.3).
    let workspace_path = match args.get("workspaceOverride").and_then(|v| v.as_str()) {
        None => None,
        Some(value) if is_inherit_workspace_override(value) => {
            return Ok(invalid_input_error(
                "workspaceOverride \"current\"/\".\"/\"inherit\" refers to the caller device and cannot be used for a remote session; pass an absolute path on the target device or omit workspaceOverride.",
                ToolGroup::Agent,
            ));
        }
        Some(value) if is_absolute_for_platform(value, &peer.platform) => Some(value.to_string()),
        Some(value) => {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "workspaceOverride '{value}' is not an absolute path on the target device ({}); a remote session only accepts an absolute workspace path on the target device.",
                    peer.platform
                ),
                ToolGroup::Agent,
            )
            .to_mcp_result());
        }
    };

    // The remote device resolves the assistant itself; the complexity tier
    // maps to a model/provider override exactly like the local path. The
    // local plugin-frontmatter override does not apply — plugin skills are
    // not shared between devices.
    let resolved_model = resolve_model_for_complexity(complexity).await?;
    let client = match remote_client() {
        Ok(client) => client,
        Err(result) => return Ok(result),
    };
    let request = CreateSessionRequest {
        name: None,
        assistant_id: assistant_id.clone(),
        model: resolved_model
            .as_ref()
            .map(|resolved| resolved.model.clone()),
        provider: resolved_model
            .as_ref()
            .map(|resolved| resolved.provider.clone()),
        workspace_path,
        workspace_isolation: None,
        docker_config: None,
        execution_mode: None,
        request: Some(task.clone()),
        parent_session_id: None,
        max_depth: None,
        max_fanout: None,
        org_id: None,
        org_name: None,
        org_root_session_id: None,
        max_input_context: None,
    };
    let response = match client.create_session(&peer.node_id, request).await {
        Ok(response) => response,
        Err(error) => {
            let message = remote_call_error_message(tool_name, &peer.name, &error);
            // The caller cannot know the target's per-device assistant UUIDs,
            // so a miss is recoverable: point at the device's assistant list
            // (#3887).
            if message.contains("Assistant not found") || message.contains("Assistant name") {
                return Ok(guided_error(ErrorCategory::InvalidInput, message, ToolGroup::Agent)
                    .guidance(vec![format!(
                        "Use agent__listAgents(type=\"configs\", device=\"{}\") to see the assistant ids and names on that device, then pass an exact id or a unique exact name as configId.",
                        peer.name
                    )])
                    .to_mcp_result());
            }
            return Ok(remote_call_error_result(tool_name, &peer.name, error));
        }
    };

    let remote_ref = format!("{}@{}", peer.node_id, response.id);
    if wait_for_result.value {
        let mut check_args = json!({ "sessionId": remote_ref, "wait": true });
        if let Some(timeout) = args.get("timeout") {
            check_args["timeout"] = timeout.clone();
        }
        return check_session(server, check_args, caller_session_id).await;
    }

    let message = format!(
        "Session started on device '{}' (remote session ID: {}).",
        peer.name, remote_ref
    );
    let hint = SuccessHint::new(
        message.clone(),
        vec![format!(
            "Use agent__checkSession(\"{remote_ref}\", wait=true) to wait for the answer."
        )],
    );
    let mut data = build_agent_tool_data(
        tool_name,
        "session",
        Some(&remote_ref),
        &message,
        "started",
        vec![],
    );
    insert_remote_ref_fields(
        &mut data,
        &remote_ref,
        &peer.node_id,
        &response.id,
        &peer.name,
    );
    data.insert("assistantId".to_string(), Value::String(assistant_id));
    data.insert("task".to_string(), Value::String(task));
    data.insert(
        "complexity".to_string(),
        Value::String(complexity.to_string()),
    );
    if let Some(resolved) = resolved_model.as_ref() {
        data.insert("model".to_string(), Value::String(resolved.model.clone()));
        data.insert(
            "provider".to_string(),
            Value::String(resolved.provider.clone()),
        );
    }
    Ok(hint.to_mcp_result_with_data(Some(Value::Object(data))))
}

/// `checkSession` against a remote session: map the remote status snapshot to
/// the current result format; `wait=true` polls until the status is
/// wait-complete or `timeout` ends (#3661).
pub async fn remote_check_session(
    server: &AgentServer,
    node_id: &str,
    remote_id: &str,
    session_ref: &str,
    wait: bool,
    timeout_secs: u64,
) -> Result<MCPResult, String> {
    let peer = match paired_device(server, node_id).await {
        Ok(peer) => peer,
        Err(result) => return Ok(result),
    };
    let client = match remote_client() {
        Ok(client) => client,
        Err(result) => return Ok(result),
    };
    // Clamping an extreme `timeout` keeps the deadline arithmetic from
    // panicking (#3661 review S1.1); ten years effectively means "wait
    // until complete".
    let deadline =
        Instant::now() + Duration::from_secs(timeout_secs.min(315_360_000 /* 10 years */));
    // The loop only exits through the wait-complete/timeout break, so `status`
    // is always assigned before it is read below.
    let status;
    loop {
        match client.get_session(node_id, remote_id).await {
            Ok(snapshot) => {
                let fetched = snapshot
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string();
                if !wait || is_wait_complete_status(&fetched) || Instant::now() >= deadline {
                    status = fetched;
                    break;
                }
            }
            Err(error) => {
                // A dropped connection during a wait may recover; the remote
                // side is idempotent per request, but a fresh status read is
                // safe to retry.
                if wait && error.is_connection_lost() && Instant::now() < deadline {
                    tokio::time::sleep(REMOTE_POLL_INTERVAL).await;
                    continue;
                }
                return Ok(remote_call_error_result("checkSession", &peer.name, error));
            }
        }
        tokio::time::sleep(REMOTE_POLL_INTERVAL).await;
    }

    // The remote transcript rides along best-effort: a failed read only
    // drops the output, the status is the point of the call. Remote
    // messages arrive newest-first (the backend orders by rowid DESC),
    // exactly what `latest_session_output` expects (#3661 review G1.2).
    let remote_output = client
        .get_messages(node_id, remote_id, Some(500))
        .await
        .ok()
        .and_then(|body| body.get("messages").and_then(Value::as_array).cloned())
        .map(|messages| latest_session_output(&messages))
        .filter(|output| !session_output_is_missing(output));
    let timed_out = wait && !is_wait_complete_status(&status);
    let mut message = format!(
        "Remote session {session_ref} on device '{}' is {status}",
        peer.name
    );
    if timed_out {
        message.push_str(" (timed out waiting)");
    }
    if let Some(output) = remote_output.as_deref() {
        message.push_str(&format!("\n\nResult:\n{output}"));
        message.push_str(&format!(
            "\n\nIf you need more detail, use agent__messageToSession(\"{session_ref}\", message=\"Please share the complete output or file contents.\") to ask the remote session for the full result."
        ));
    }
    let hint = SuccessHint::new(
        message.clone(),
        vec![format!(
            "Use agent__checkSession(\"{session_ref}\", wait=true) to wait for completion."
        )],
    );
    let next_actions = vec![json!({
        "toolName": "agent__checkSession",
        "reason": "Poll the remote session again for the latest status.",
        "args": { "sessionId": session_ref, "wait": true },
    })];
    let mut data = build_agent_tool_data(
        "checkSession",
        "session",
        Some(session_ref),
        &message,
        "ok",
        next_actions,
    );
    data.insert("status".to_string(), Value::String(status));
    data.insert("timedOut".to_string(), Value::Bool(timed_out));
    if let Some(output) = remote_output {
        // Same `result` field the local checkSession result carries.
        data.insert("result".to_string(), Value::String(output));
    }
    insert_remote_ref_fields(&mut data, session_ref, node_id, remote_id, &peer.name);
    Ok(hint.to_mcp_result_with_data(Some(Value::Object(data))))
}

/// `messageToSession` against a remote session: deliver through the remote
/// Session API. Reset is not part of the remote API; following the remote
/// answer stays with `agent__checkSession` (#3661).
pub async fn remote_send_message(
    server: &AgentServer,
    node_id: &str,
    remote_id: &str,
    session_ref: &str,
    message_text: &str,
    reset: bool,
    wait_for_response: bool,
) -> Result<MCPResult, String> {
    if reset {
        return Ok(invalid_input_error(
            "reset is not supported for remote sessions; the remote Session API only delivers follow-up messages.",
            ToolGroup::Agent,
        ));
    }
    let peer = match paired_device(server, node_id).await {
        Ok(peer) => peer,
        Err(result) => return Ok(result),
    };
    let client = match remote_client() {
        Ok(client) => client,
        Err(result) => return Ok(result),
    };
    let response = match client.send_message(node_id, remote_id, message_text).await {
        Ok(response) => response,
        Err(error) => {
            return Ok(remote_call_error_result(
                "messageToSession",
                &peer.name,
                error,
            ));
        }
    };
    let message_id = response
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let mut message = format!(
        "Message delivered to remote session {session_ref} on device '{}' (message ID: {message_id}).",
        peer.name
    );
    let mut hint_actions = vec![];
    if wait_for_response {
        message.push_str(
            " Delivery is asynchronous: the remote device runs the message on its own schedule.",
        );
        hint_actions.push(format!(
            "Use agent__checkSession(\"{session_ref}\", wait=true) to wait for the answer."
        ));
    }
    let hint = SuccessHint::new(message.clone(), hint_actions);
    let mut data = build_agent_tool_data(
        "messageToSession",
        "session",
        Some(session_ref),
        &message,
        "delivered",
        vec![],
    );
    insert_remote_ref_fields(&mut data, session_ref, node_id, remote_id, &peer.name);
    Ok(hint.to_mcp_result_with_data(Some(Value::Object(data))))
}

/// `stopSession` against a remote session: terminate through the remote
/// Session API (#3661).
pub async fn remote_stop_session(
    server: &AgentServer,
    node_id: &str,
    remote_id: &str,
    session_ref: &str,
) -> Result<MCPResult, String> {
    let peer = match paired_device(server, node_id).await {
        Ok(peer) => peer,
        Err(result) => return Ok(result),
    };
    let client = match remote_client() {
        Ok(client) => client,
        Err(result) => return Ok(result),
    };
    if let Err(error) = client.terminate_session(node_id, remote_id).await {
        return Ok(remote_call_error_result("stopSession", &peer.name, error));
    }
    let message = format!(
        "Remote session {session_ref} on device '{}' was terminated.",
        peer.name
    );
    let hint = SuccessHint::new(message.clone(), vec![]);
    let mut data = build_agent_tool_data(
        "stopSession",
        "session",
        Some(session_ref),
        &message,
        "stopped",
        vec![],
    );
    data.insert("stopped".to_string(), Value::Bool(true));
    insert_remote_ref_fields(&mut data, session_ref, node_id, remote_id, &peer.name);
    Ok(hint.to_mcp_result_with_data(Some(Value::Object(data))))
}

/// Inserts the shared remote-reference fields into a tool result payload
/// (#3661).
fn insert_remote_ref_fields(
    data: &mut serde_json::Map<String, Value>,
    session_ref: &str,
    node_id: &str,
    remote_id: &str,
    device_name: &str,
) {
    data.insert(
        "sessionId".to_string(),
        Value::String(session_ref.to_string()),
    );
    data.insert(
        "remoteNodeId".to_string(),
        Value::String(node_id.to_string()),
    );
    data.insert(
        "remoteSessionId".to_string(),
        Value::String(remote_id.to_string()),
    );
    data.insert(
        "deviceName".to_string(),
        Value::String(device_name.to_string()),
    );
}
