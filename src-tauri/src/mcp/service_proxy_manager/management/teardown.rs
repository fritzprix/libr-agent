//! Force-stop teardown: the per-session workflow-execution ids, session
//! resource cleanup, and the foreground-process cancellation markers.

use super::MCPServiceProxyManager;

pub async fn shutdown_stdio_manager_with_timeout(
    stdio_mgr: crate::mcp::session_isolation::SessionMCPManager,
    session_id: &str,
    context: &str,
) {
    match tokio::time::timeout(std::time::Duration::from_secs(3), stdio_mgr.shutdown_all()).await {
        Ok(_) => {
            log::debug!(
                "Successfully shut down stdio processes for session: {} ({})",
                session_id,
                context
            );
        }
        Err(_) => {
            log::warn!(
                "Timeout waiting for stdio processes shutdown in {} for session: {}; continuing",
                context,
                session_id
            );
        }
    }
}

impl MCPServiceProxyManager {
    /// Cancel resources owned by a session without destroying its proxy.
    ///
    /// Soft workflow cancellation keeps the proxy alive so the session can be
    /// resumed, therefore resource cleanup must be routed through the existing
    /// session-bound builtin server instances.
    pub async fn kill_session_processes(&self, session_id: &str) -> Result<usize, String> {
        let Some(proxy) = self.get_proxy(session_id).await else {
            log::debug!(
                "No MCP proxy found while cancelling resources for session {}",
                session_id
            );
            return Ok(0);
        };

        proxy.kill_session_processes().await
    }

    /// Force-stop cleanup for explicit terminate/delete (issue #2633).
    ///
    /// Invalidates the session's current workflow execution id so late tool
    /// dispatches from the terminated execution are rejected before they can
    /// lazily recreate instances, marks its builtin servers terminated so no
    /// new session-owned resource can be created, and kills the resources that
    /// already exist — all while the proxy is still alive, so ownership is
    /// available until cleanup completes. Idempotent; safe to call when no
    /// proxy exists. Returns the killed resource count.
    pub async fn terminate_session_resources(&self, session_id: &str) -> usize {
        self.begin_session_execution(session_id).await;

        let Some(proxy) = self.get_proxy(session_id).await else {
            log::debug!(
                "No MCP proxy found while force-stopping resources for session {}",
                session_id
            );
            return 0;
        };

        // Mark before kill: a dispatch that inserted its registry entry after
        // the mark is caught by the per-server guard, and one that raced ahead
        // of the mark is caught by the sweep below (or its late-pid killer).
        proxy.mark_session_terminated();

        let report = proxy.force_stop_session_resources().await;
        if !report.failures.is_empty() {
            // The sweep reports partial cleanup honestly: the killed count is
            // returned even when some servers failed (issue #2633 S2.1).
            log::warn!(
                "Partial force-stop cleanup for session {}: {} resource(s) killed; failures: {}",
                session_id,
                report.killed,
                report.failures.join("; ")
            );
        }
        report.killed
    }

    /// Start a new workflow execution for a session and return its id.
    ///
    /// Called when an explicit entry (a user/API message, a resume, reload,
    /// regenerate, or a scheduled wake that starts a workflow) begins a new
    /// execution, and by every terminate/delete to invalidate the current
    /// one. The entry points store the returned id on their `AgentSession`
    /// (`workflow_execution`), and that execution's tool batches carry it to
    /// [`Self::call_tool_with_execution`], so a terminate (or a newer
    /// execution) rejects the old execution's dispatches whenever they reach
    /// dispatch — even if they enter only after the terminate (issue #3131
    /// G1.1, replacing the #2633 fence). The entry is kept so ids stay
    /// monotonic.
    pub async fn begin_session_execution(&self, session_id: &str) -> u64 {
        let mut executions = self.session_executions.lock().await;
        let id = executions.entry(session_id.to_string()).or_insert(0);
        *id += 1;
        *id
    }

    /// The session's current workflow-execution id (`0` when never bumped).
    ///
    /// Execution entries store this on their `AgentSession`; dispatch paths
    /// compare their carried id against it via
    /// [`Self::reject_if_execution_moved`], and session-level `call_tool`
    /// captures it at entry for its own await windows (issue #3131).
    pub async fn session_execution(&self, session_id: &str) -> u64 {
        self.session_executions
            .lock()
            .await
            .get(session_id)
            .copied()
            .unwrap_or(0)
    }

    /// Reject a dispatch whose captured execution id no longer matches the
    /// session's live one (issue #3131): either the execution was terminated,
    /// or a newer execution began while this dispatch was resolving. A newer
    /// execution's own dispatches capture the current id and pass.
    pub(crate) async fn reject_if_execution_moved(
        &self,
        session_id: &str,
        execution: u64,
    ) -> Result<(), String> {
        let current = self
            .session_executions
            .lock()
            .await
            .get(session_id)
            .copied();
        match current {
            Some(id) if id != execution => Err(format!(
                "Session '{}' was terminated or restarted while this tool call was resolving; the late dispatch was rejected. Send a new message if needed.",
                session_id
            )),
            _ => Ok(()),
        }
    }

    /// Mark that a user cancel stopped a foreground process. The result of the
    /// running tool consumes this marker so the workflow can continue normally.
    pub async fn mark_process_cancel_pending(&self, session_id: &str) {
        self.process_cancel_pending
            .lock()
            .await
            .insert(session_id.to_string());
    }

    /// Consume the foreground-process cancellation marker for a session.
    pub async fn take_process_cancel_pending(&self, session_id: &str) -> bool {
        self.process_cancel_pending.lock().await.remove(session_id)
    }

    /// Clear the process-cancellation marker. Called before each tool runs and
    /// when a new workflow starts, so a stale cancel does not mark a later tool.
    pub async fn clear_process_cancel_pending(&self, session_id: &str) {
        self.process_cancel_pending.lock().await.remove(session_id);
    }

    /// Run one tool call and report whether a process cancel was marked while
    /// it ran. A marker left from before the call does not count.
    pub async fn run_with_process_cancel_scope<F, T>(&self, session_id: &str, tool: F) -> (T, bool)
    where
        F: std::future::Future<Output = T>,
    {
        self.clear_process_cancel_pending(session_id).await;
        let output = tool.await;
        let cancelled = self.take_process_cancel_pending(session_id).await;
        (output, cancelled)
    }
}
