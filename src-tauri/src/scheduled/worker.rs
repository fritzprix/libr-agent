//! Background scheduler worker.
//!
//! Polls once per minute, loads due tasks from the DB, and dispatches each
//! to `runner::execute_task`.  Mirrors the `IndexingWorker` pattern.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::sleep;

use crate::agent::events::AgentEventDispatcher;
use crate::agent::AgentSessionManager;

use super::runner;

/// Background worker that fires due scheduled tasks.
pub struct SchedulerWorker {
    /// Held to prevent the spawned task from being dropped (cancelled).
    _task_handle: tokio::task::JoinHandle<()>,
}

impl SchedulerWorker {
    /// Start the worker.  `check_interval` defaults to 60 s in production.
    ///
    /// Spawns the polling loop on the ambient Tokio runtime, so call this from
    /// a runtime context — the GUI setup does so from its startup future
    /// (#3344). The manager and dispatcher are injected instead of read from
    /// Tauri state.
    pub fn new(
        manager: AgentSessionManager,
        dispatcher: Arc<dyn AgentEventDispatcher>,
        check_interval: Duration,
    ) -> Self {
        let task_handle = tokio::spawn(async move {
            worker_loop(manager, dispatcher, check_interval).await;
        });

        Self {
            _task_handle: task_handle,
        }
    }
}

async fn worker_loop(
    manager: AgentSessionManager,
    dispatcher: Arc<dyn AgentEventDispatcher>,
    check_interval: Duration,
) {
    // No frontend-ready wait: LLM requests are answered by the Rust executor
    // or fail with an explicit error (#3094), so a WebView is never required.
    log::info!(
        "⏰ Scheduled task worker started (interval: {:?})",
        check_interval
    );

    // Run an immediate check on startup to catch any tasks missed while the app
    // was closed (e.g. next_run_at was 11:40, app restarted at 11:50).
    let now_ms = chrono::Utc::now().timestamp_millis();
    if let Err(e) = runner::execute_due_tasks(&manager, dispatcher.as_ref(), now_ms).await {
        log::error!("⏰ Scheduled task runner error (startup check): {}", e);
    }

    loop {
        sleep(check_interval).await;

        let now_ms = chrono::Utc::now().timestamp_millis();

        if let Err(e) = runner::execute_due_tasks(&manager, dispatcher.as_ref(), now_ms).await {
            log::error!("⏰ Scheduled task runner error: {}", e);
        }
    }
}
