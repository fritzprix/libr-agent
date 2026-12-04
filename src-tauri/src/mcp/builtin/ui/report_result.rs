use serde_json::{json, Value};

use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::types::{MCPContent, MCPResult, ServiceInfo};

use super::non_empty_string_arg;

pub(super) async fn report_result(
    args: Value,
    session_id: Option<String>,
) -> Result<MCPResult, String> {
    let result = match non_empty_string_arg(&args, "result") {
        Some(v) => v,
        None if args.get("result").is_some() => {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                "result must be a non-empty string",
                ToolGroup::UI,
            )
            .with_guidance(vec![
                "Put the full user-facing outcome in `result`".to_string(),
                "Include key outputs, paths, and any caveats".to_string(),
            ])
            .to_mcp_result());
        }
        None => return Ok(missing_param_error("result", ToolGroup::UI)),
    };

    // Optional: only meaningful when the request has checkable criteria.
    let criteria = non_empty_string_arg(&args, "criteria");
    let proof = non_empty_string_arg(&args, "proof");

    let format = args
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    let title = args.get("title").and_then(|v| v.as_str());
    let status = args
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("success");

    if !["success", "partial", "blocked"].contains(&status) {
        return Ok(guided_error(
            ErrorCategory::InvalidInput,
            format!(
                "Invalid status '{}'. Supported: success, partial, blocked",
                status
            ),
            ToolGroup::UI,
        )
        .with_guidance(vec![
            "Use success when the task is fully complete".to_string(),
            "Use partial when delivering best-effort results with known gaps".to_string(),
            "Use blocked when you cannot finish without external help".to_string(),
        ])
        .to_mcp_result());
    }

    let export_paths: Vec<String> = args
        .get("export_paths")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();

    let mut deliverables = Vec::new();
    // Only enforce on-disk existence when we actually probed a session workspace.
    // Without session_id we must not reject (cannot safely touch the host FS).
    let mut missing_export_paths: Vec<String> = Vec::new();
    // Load attach metadata once: the sync branch below and the Docker hint in
    // the missing-paths error both need it (#2972 item 5).
    let attach_metadata = match session_id.as_deref() {
        Some(sid) if !export_paths.is_empty() => {
            crate::services::container_attach_fs::load_session(sid)
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let docker_session = attach_metadata.as_ref().is_some_and(|session| {
        session.workspace_isolation
            == crate::models::workspace_isolation::WorkspaceIsolationMode::Docker
    });
    if !export_paths.is_empty() {
        for path_str in &export_paths {
            let (exists, size_bytes, extension, name, absolute_path) = if let Some(ref sid) =
                session_id
            {
                match crate::services::WorkspaceService::resolve_path_for_session(sid, path_str)
                    .await
                {
                    Ok(full_path) => {
                        // Attach mode: pull container → staging so shell-written
                        // deliverables are visible before the host exists() probe.
                        // Propagate non-missing docker failures (same as
                        // sync_attach_before_host_read) — never trust stale staging.
                        if let Some(session) = attach_metadata.as_ref() {
                            if let Err(err) =
                                crate::services::container_attach_fs::pull_container_file_to_host(
                                    session, &full_path,
                                )
                                .await
                            {
                                return Ok(guided_error(
                                    ErrorCategory::OperationFailed,
                                    format!(
                                        "Cannot verify export_paths: attach sync failed for {path_str}: {err}"
                                    ),
                                    ToolGroup::UI,
                                )
                                .with_guidance(attach_sync_failure_guidance(&err))
                                .to_mcp_result_with_data(Some(json!({
                                    "attach_sync_failed_path": path_str,
                                    "error": err,
                                }))));
                            }
                        }
                        let exists = full_path.exists();
                        let size = if exists {
                            std::fs::metadata(&full_path).map(|m| m.len()).ok()
                        } else {
                            None
                        };
                        let ext = full_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_string());
                        let file_name = full_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(path_str)
                            .to_string();
                        // Strip Windows `\\?\` before slash-normalize so UI
                        // "Open" does not receive an unopenable `//?/` path.
                        let abs = crate::mcp::builtin::utils::display_workspace_path(&full_path)
                            .replace('\\', "/");
                        (exists, size, ext, file_name, Some(abs))
                    }
                    Err(_) => (false, None, None, path_str.clone(), None),
                }
            } else {
                // Safe fallback when no session/workspace is available: do not probe host filesystem
                let p = std::path::Path::new(path_str);
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_string());
                let file_name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(path_str)
                    .to_string();
                (false, None, ext, file_name, None)
            };

            if session_id.is_some() && !exists {
                missing_export_paths.push(path_str.clone());
            }

            deliverables.push(json!({
                "path": path_str,
                "absolute_path": absolute_path,
                "name": name,
                "size_bytes": size_bytes,
                "extension": extension,
                "exists": exists,
            }));
        }
    }

    // checkSession-safe reject: do not emit Resource/STOP/type=reportResult.
    // Missing files + success+STOP would settle Idle via RecurringStop and let
    // parent checkSession (#2044) promote a hollow deliverable.
    if status == "success" && !missing_export_paths.is_empty() {
        let missing_list = missing_export_paths.join(", ");
        // #2731 2697 D-1, #2972 review G1.1: this branch is only reached
        // after any attach sync succeeded (or none was needed), so daemon
        // unreachability cannot be claimed here — the attach-sync-failure
        // path above names it when a Docker call actually failed. What is
        // known: a Docker session can hold files inside the container,
        // outside the mounted workspace, where no sync can see them.
        let docker_suffix = if docker_session {
            " This session is Docker-isolated: files written inside the \
             container outside the mounted workspace stay there and never \
             appear on the host."
        } else {
            ""
        };
        let mut guidance = vec![
            "Write each missing deliverable with workspace__writeFile (or correct the path)."
                .to_string(),
            "Verify the file exists (workspace__readFile / listDirectory), then call ui__reportResult again."
                .to_string(),
        ];
        if docker_session {
            guidance.push(
                "Write deliverables inside the session's mounted workspace so they \
                 can be synced to the host."
                    .to_string(),
            );
        }
        guidance.push(
            "Use status=partial only when intentionally delivering with known gaps — never claim success for missing files."
                .to_string(),
        );
        return Ok(guided_error(
            ErrorCategory::InvalidInput,
            format!(
                "Cannot report status=success: export_paths not found on disk: {missing_list}.{docker_suffix}"
            ),
            ToolGroup::UI,
        )
        .with_guidance(guidance)
        .to_mcp_result_with_data(Some(json!({
            "missing_export_paths": missing_export_paths,
            "docker_session": docker_session,
            "deliverables": deliverables,
        }))));
    }

    let display_title = title.unwrap_or(match status {
        "partial" => "Partial result",
        "blocked" => "Blocked",
        _ => "Result",
    });

    // Keep `Result:\n{body}\n\nSTOP:` stable for parent checkSession extraction.
    let mut summary = format!(
        "Final result reported (status={status}).\n\
         Title: {display_title}\n"
    );
    if let Some(criteria) = criteria {
        summary.push_str(&format!("Acceptance criteria:\n{criteria}\n\n"));
    }
    if let Some(proof) = proof {
        summary.push_str(&format!("Verification proof:\n{proof}\n\n"));
    }
    summary.push_str(&format!(
        "Result:\n{result}\n\n\
         STOP: Do not call any more tools. The task outcome is already delivered. \
         End your turn now with at most a one-sentence confirmation."
    ));

    let structured_data = json!({
        "type": "reportResult",
        "status": status,
        "format": format,
        "title": display_title,
        "criteria": criteria,
        "proof": proof,
        "result": result,
        "deliverables": deliverables,
    });

    // Keep a minimal MCP UI resource so the existing workflow stop path
    // (`tool` message with Resource → settle idle / RecurringStop) still fires.
    // The chat UI prefers structured_content (ReportResultCard) over iframe render.
    let message_id = uuid::Uuid::new_v4().to_string();
    let stop_marker_resource = MCPContent::Resource {
        resource: json!({
            "uri": format!("ui://result/{}", message_id),
            "mimeType": "text/plain",
            "text": "",
        }),
        service_info: ServiceInfo {
            server_name: "ui".to_string(),
            tool_name: "reportResult".to_string(),
            backend_type: "BuiltInRust".to_string(),
        },
    };

    // Episode complete: drop goal/todos/scratchpad so the next user request
    // is not steered by stale planning context. partial/blocked keep planning
    // for resume; missing-export reject never reaches here.
    if status == "success" {
        if let Some(ref sid) = session_id {
            crate::agent::planning_reset::clear_planning_state_after_report_result_success(sid)
                .await;
        }
    }

    Ok(MCPResult {
        content: Some(vec![
            MCPContent::Text { text: summary },
            stop_marker_resource,
        ]),
        structured_content: Some(structured_data),
        is_error: Some(false),
    })
}

/// Guidance for a failed attach sync in `reportResult`: name the Docker
/// daemon only when the error actually reports one unreachable — a missing
/// or stopped container needs a different fix than a stopped daemon
/// (#2972 review G1.1).
pub(crate) fn attach_sync_failure_guidance(err: &str) -> Vec<String> {
    let first = if crate::services::container_attach_fs::is_daemon_unreachable_error(err) {
        "The Docker daemon is unreachable — start Docker (or Docker Desktop) so the \
         container file can be synced, then retry."
            .to_string()
    } else {
        "Retry after the attach container is reachable (docker cp / sync).".to_string()
    };
    vec![
        first,
        "Do not claim status=success until export_paths can be synced from the container."
            .to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::attach_sync_failure_guidance;

    #[test]
    fn attach_sync_guidance_names_daemon_only_when_observed() {
        // #2972 review G1.1: "daemon unreachable" must come from the actual
        // Docker error, never just from the session being Docker-isolated.
        let daemon_err = "docker cp abc123:/app/work/task.txt /tmp/task.txt failed: \
                          Cannot connect to the Docker daemon at unix:///var/run/docker.sock. \
                          Is the docker daemon running?";
        let guidance = attach_sync_failure_guidance(daemon_err);
        assert!(
            guidance[0].contains("Docker daemon is unreachable"),
            "observed daemon failure must name the daemon: {guidance:?}"
        );

        let container_err = "docker cp failed: Error response from daemon: No such container: xyz";
        let guidance = attach_sync_failure_guidance(container_err);
        assert!(
            !guidance[0].contains("daemon is unreachable"),
            "a missing container must not be reported as a dead daemon: {guidance:?}"
        );
        assert!(
            guidance[0].contains("attach container is reachable"),
            "{guidance:?}"
        );
    }
}
