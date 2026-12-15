use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, SuccessHint, ToolGroup,
};
use crate::mcp::builtin::workspace::terminal_manager;
use crate::mcp::builtin::workspace::WorkspaceServer;
use crate::mcp::types::MCPResult;
use serde_json::Value;

/// Bounded number of recent lines per stream attached to a `waitForProcess`
/// timeout response (#3118). Matches the `readProcessOutput` default tail.
const TIMEOUT_TAIL_LINES: usize = 20;

impl WorkspaceServer {
    pub async fn handle_wait_for_process(
        &self,
        args: Value,
        session_id: &str,
    ) -> Result<MCPResult, String> {
        let process_id = match args.get("processId").and_then(|v| v.as_str()) {
            Some(id) => id,
            None => {
                return Ok(missing_param_error("processId", ToolGroup::Workspace));
            }
        };

        let timeout_secs = args.get("timeout").and_then(|v| v.as_u64()).unwrap_or(30);
        let timeout = std::time::Duration::from_secs(timeout_secs);
        let start_time = std::time::Instant::now();
        let is_polling_mode = timeout_secs == 0;

        // Loop for blocking wait (or single iteration for polling)
        loop {
            // Check process status and update usage statistics if polling
            let (status, entry_data, should_show_guidance, notifier) = {
                let mut registry = self.process_registry.write().await;

                if let Some(entry) = registry.entries.get_mut(process_id) {
                    if entry.session_id != session_id {
                        return Ok(guided_error(
                            ErrorCategory::PermissionDenied,
                            format!("Process '{}' not found in current session", process_id),
                            ToolGroup::Workspace,
                        )
                        .guidance(vec!["Process belongs to another session".to_string()])
                        .to_mcp_result());
                    }

                    // Poll tracking logic (migrated from pollProcess)
                    // We interpret every check as a "poll" for statistical purposes
                    let now = chrono::Utc::now();
                    entry.last_poll_at = Some(now);
                    entry.poll_count += 1;

                    let is_running = terminal_manager::is_active_process_status(&entry.status);
                    let status_label = terminal_manager::process_status_label(&entry.status);
                    if is_running {
                        if entry.first_running_poll_at.is_none() {
                            entry.first_running_poll_at = Some(now);
                        }
                    } else {
                        entry.poll_tracker.reset();
                        entry.first_running_poll_at = None;
                    }

                    // Strict polling guidance only for 0-timeout calls to avoid blocking long-waits
                    let threshold = crate::config::poll_threshold();
                    let guidance = is_polling_mode
                        && is_running
                        && entry.poll_tracker.observe(&status_label, threshold)
                            == crate::agent::poll_tracker::PollTrackerVerdict::Excessive;

                    // Clone entry data before the mutable borrow of `entry` ends so we can
                    // subsequently take an immutable borrow for the completion notifier.
                    // (NLL ends the mutable borrow after the last use of `entry`.)
                    let status_clone = entry.status.clone();
                    let entry_clone = entry.clone();

                    // Grab the completion notifier while still holding the write lock.
                    let notifier = registry.completion_notifiers.get(process_id).cloned();

                    (status_clone, entry_clone, guidance, notifier)
                } else {
                    // Check available processes for error recovery
                    let available: Vec<String> = registry
                        .entries
                        .values()
                        .filter(|e| e.session_id == session_id)
                        .take(5)
                        .map(|e| format!("{} [{}]", e.id, e.command))
                        .collect();

                    let available_text = if available.is_empty() {
                        "No processes found in this session".to_string()
                    } else {
                        format!("Available processes: {}", available.join(", "))
                    };

                    return Ok(guided_error(
                        ErrorCategory::ResourceNotFound,
                        format!("Process '{}' is not registered in this session", process_id),
                        ToolGroup::Workspace,
                    )
                    .guidance(super::not_found::process_not_found_guidance(available_text))
                    .to_mcp_result());
                }
            };

            // 1. Success Condition: Process Finished (Always return immediately)
            if matches!(
                status,
                terminal_manager::ProcessStatus::Finished
                    | terminal_manager::ProcessStatus::Failed
                    | terminal_manager::ProcessStatus::Killed
            ) {
                // Drop idle "Running Processes: None" cache so the next turn can
                // pick up the Recently Finished window for this processId.
                self.invalidate_context_cache().await;

                let status_label = terminal_manager::process_status_label(&status);
                let loop_fingerprint =
                    format!("{status_label}:{}", entry_data.exit_code.unwrap_or(-1));
                let response = serde_json::json!({
                    "process_id": process_id,
                    "status": status_label,
                    "loopFingerprint": loop_fingerprint,
                    "command": entry_data.command,
                    "exit_code": entry_data.exit_code,
                    "pid": entry_data.pid,
                    "started_at": entry_data.started_at.to_rfc3339(),
                    "finished_at": entry_data.finished_at.map(|t| t.to_rfc3339()),
                });

                return Ok(SuccessHint::new(
                    format!("Process {} finished with status: {:?}", process_id, status),
                    SuccessHint::for_tool("waitForProcess", ToolGroup::Workspace),
                )
                .to_mcp_result_with_data(Some(response)));
            }

            // 2. Polling Mode: Return current status immediately (even if Running)
            if is_polling_mode {
                let status_label = terminal_manager::process_status_label(&status);
                let loop_fingerprint =
                    format!("{status_label}:{}", entry_data.exit_code.unwrap_or(-1));
                let response = serde_json::json!({
                    "process_id": process_id,
                    "status": status_label,
                    "loopFingerprint": loop_fingerprint,
                    "command": entry_data.command,
                    "exit_code": entry_data.exit_code,
                    "pid": entry_data.pid,
                    "started_at": entry_data.started_at.to_rfc3339(),
                    // finished_at is None if running
                    "finished_at": entry_data.finished_at.map(|t| t.to_rfc3339()),
                });

                if should_show_guidance {
                    return Ok(guided_error(
                        ErrorCategory::InvalidState,
                        "Excessive polling detected".to_string(),
                        ToolGroup::Workspace,
                    )
                    .guidance(vec![
                        "Wait a few seconds before checking again".to_string(),
                        crate::mcp::builtin::error_guidance::wait_for_process_hint(Some(
                            process_id,
                        )),
                    ])
                    .to_mcp_result());
                }

                return Ok(SuccessHint::new(
                    format!("Process {} is currently {:?}", process_id, status),
                    SuccessHint::for_tool("waitForProcess", ToolGroup::Workspace),
                )
                .to_mcp_result_with_data(Some(response)));
            }

            // 3. Timeout Check (Blocking Mode only)
            if start_time.elapsed() >= timeout {
                // Attach a bounded tail of recent output so the model can see
                // what the process is doing instead of blindly raising the
                // timeout (#3118). Same per-stream default as readProcessOutput.
                let (stdout_tail, stderr_tail) = {
                    let registry = self.process_registry.read().await;
                    let streaming = registry.streaming_handles.get(process_id).cloned();
                    let stdout_path = registry
                        .entries
                        .get(process_id)
                        .map(|entry| super::read_output::stream_file_path(entry, "stdout"))
                        .unwrap_or_default();
                    let stderr_path = registry
                        .entries
                        .get(process_id)
                        .map(|entry| super::read_output::stream_file_path(entry, "stderr"))
                        .unwrap_or_default();
                    let stdout = super::read_output::read_stream_prefer_live(
                        streaming.as_ref(),
                        &stdout_path,
                        "stdout",
                        "tail",
                        TIMEOUT_TAIL_LINES,
                    )
                    .await;
                    let stderr = super::read_output::read_stream_prefer_live(
                        streaming.as_ref(),
                        &stderr_path,
                        "stderr",
                        "tail",
                        TIMEOUT_TAIL_LINES,
                    )
                    .await;
                    (stdout, stderr)
                };

                let mut message = format!(
                    "Timeout waiting for process {} ({}s). The process keeps running in the background; the timeout does not stop it.",
                    process_id, timeout_secs
                );
                // Keep read failures visible: a failed tail must never be
                // reported as the genuinely-empty "No output captured yet." case.
                let mut tail_sections: Vec<String> = Vec::new();
                for (stream_label, tail) in [("stdout", &stdout_tail), ("stderr", &stderr_tail)] {
                    match tail {
                        Ok(lines) if !lines.is_empty() => tail_sections.push(format!(
                            "\n\nRecent {stream_label} (last {} lines):\n{}",
                            TIMEOUT_TAIL_LINES,
                            lines.join("\n")
                        )),
                        Ok(_) => {}
                        Err(error) => tail_sections.push(format!(
                            "\n\nRecent {stream_label} could not be read: {error}"
                        )),
                    }
                }
                if tail_sections.is_empty() {
                    message.push_str("\nNo output captured yet.");
                } else {
                    for section in tail_sections {
                        message.push_str(&section);
                    }
                }

                return Ok(guided_error(
                    ErrorCategory::Timeout,
                    message,
                    ToolGroup::Workspace,
                )
                .guidance(vec![
                    "Read more output with workspace__readProcessOutput (bounded tail or paging with offset)"
                        .to_string(),
                    crate::mcp::builtin::error_guidance::wait_for_process_hint(Some(process_id)),
                    "Stop the process with workspace__stopProcess if it should not keep running"
                        .to_string(),
                ])
                .to_mcp_result());
            }

            // 4. Wait before next loop iteration.
            // A blocking wait holds no provider capacity (#3538): release this
            // session's slot first so another session on the same provider can
            // run LLM work while the process runs. Polling mode (`timeout == 0`)
            // and the finished fast paths above never reach this point.
            crate::agent::concurrency::release_own_provider_slot(session_id).await;
            // Use push-notification (notifier) with a 30s heartbeat fallback so the loop
            // wakes up immediately when the process finishes instead of busy-polling every 100ms.
            let remaining = timeout.saturating_sub(start_time.elapsed());
            let wait_slice = remaining.min(tokio::time::Duration::from_secs(30));
            match notifier {
                Some(n) => {
                    tokio::select! {
                        _ = n.notified() => {}
                        _ = tokio::time::sleep(wait_slice) => {}
                    }
                }
                None => {
                    // Defensive fallback: notifier missing (shouldn't happen for valid processes).
                    tokio::time::sleep(wait_slice.min(std::time::Duration::from_millis(500))).await;
                }
            }
        }
    }
}
