use crate::agent::events::{summarize_agent_event, AgentEvent, AgentEventDispatcher};
use crate::agent::llm::types::{CompactRequest, CompactStateEvent, CompletionCancelRequest};
use log::info;
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Runtime, Wry};

/// Event dispatcher backed by an owned Tauri [`AppHandle`] (a cheap clone).
/// Generic over `R: tauri::Runtime` (defaulting to [`Wry`]) so tests can pass
/// `&AppHandle<tauri::test::MockRuntime>` directly without casting (#3141).
/// Owning the handle keeps the dispatcher storable and movable into tasks (#3343).
#[derive(Clone)]
pub struct TauriEventDispatcher<R: Runtime = Wry> {
    app_handle: AppHandle<R>,
}

impl<R: Runtime> TauriEventDispatcher<R> {
    pub fn new(app_handle: &AppHandle<R>) -> Self {
        Self {
            app_handle: app_handle.clone(),
        }
    }

    /// Runtime code that only ever holds `&AppHandle<R>` (the llm paths do) takes
    /// the dispatcher from here (#2772). Same as [`Self::new`] — kept as the
    /// name used at those call sites. The handle is cloned, so the dispatcher
    /// outlives the borrow (#3343).
    pub fn from_handle(app_handle: &AppHandle<R>) -> Self {
        Self::new(app_handle)
    }
}

/// Clone the handle into a [`TauriEventDispatcher`] and share it as an
/// `Arc<dyn AgentEventDispatcher>` (#3343). MCP proxy paths take dispatchers,
/// never handles; callers outside `mcp/` wrap their handle with this at the call.
pub fn shared_event_dispatcher<R: Runtime>(
    app_handle: &AppHandle<R>,
) -> Arc<dyn AgentEventDispatcher> {
    Arc::new(TauriEventDispatcher::from_handle(app_handle))
}

impl<R: Runtime> AgentEventDispatcher for TauriEventDispatcher<R> {
    fn emit_agent_event(&self, event: AgentEvent) -> Result<(), String> {
        emit_agent_event(&self.app_handle, event)
    }

    fn emit_compact_state(&self, event: CompactStateEvent) -> Result<(), String> {
        emit_compact_state(&self.app_handle, event)
    }

    fn emit_completion_cancel(&self, request: CompletionCancelRequest) -> Result<(), String> {
        // A call running in the Rust executor has no frontend stream to abort.
        crate::agent::llm::rust_executor::cancel(&request.session_id);
        // #2788: the WebView-era `llm:completion-cancel` channel is gone. The
        // cancel rides the `agent:event` channel the stream listener already
        // listens on, so no frontend code listens for or emits a banned event.
        emit_agent_event(
            &self.app_handle,
            AgentEvent::LlmStreamCancelled {
                session_id: request.session_id,
                response_message_id: request.response_message_id,
                reason: request.reason,
                will_retry: request.will_retry,
            },
        )
    }
}

/// Safely downcast a generic [`AppHandle<R>`] to [`AppHandle<Wry>`] for paths
/// that require the production runtime (e.g. spawning background tasks or
/// creating configured MCP proxies). Returns `None` for non-Wry runtimes such
/// as `tauri::test::MockRuntime` instead of reinterpreting memory (#3141).
pub(crate) fn downcast_wry_handle<R: Runtime>(
    app_handle: &AppHandle<R>,
) -> Option<&AppHandle<Wry>> {
    (app_handle as &dyn std::any::Any).downcast_ref::<AppHandle<Wry>>()
}

/// Emit an agent event to the frontend
pub fn emit_agent_event<R: Runtime>(
    app_handle: &AppHandle<R>,
    event: AgentEvent,
) -> Result<(), String> {
    // Integration tests pass a `tauri::test::mock_app()` handle with no webview
    // event loop; `emit` / `emit_to` on that handle can hang the async runtime.
    // Production always registers the real handle during startup.
    if crate::state::get_app_handle().is_none() {
        log::debug!(
            "Skipping agent event emit (AppHandle not registered): {}",
            summarize_agent_event(&event)
        );
        return Ok(());
    }

    // Use emit_to() to broadcast to all windows (Tauri 2.x requirement)
    // EventTarget::app() sends to all webviews
    if matches!(event, AgentEvent::LlmStreamDelta { .. }) {
        // One per streamed token batch: too many for the info log.
        log::trace!("Emitting agent event: {}", summarize_agent_event(&event));
    } else {
        info!("Emitting agent event: {}", summarize_agent_event(&event));
    }
    app_handle
        .emit_to(tauri::EventTarget::app(), "agent:event", event)
        .map_err(|e| format!("Failed to emit agent event: {}", e))
}

fn emit_compact_state<R: Runtime>(
    app_handle: &AppHandle<R>,
    event: CompactStateEvent,
) -> Result<(), String> {
    app_handle
        .emit("llm:compact-state", event)
        .map_err(|e| format!("Failed to emit llm:compact-state: {}", e))
}

pub async fn emit_compact_request(
    app_handle: &AppHandle,
    event: CompactRequest,
) -> Result<(), String> {
    // Every compaction is answered in this process (#3094); there is no
    // WebView route to emit to.
    crate::agent::llm::rust_executor::try_dispatch_compaction(app_handle, &event)
        .await
        .map_err(|e| e.display_message)
}

/// Emit a resource update event (convenience wrapper)
///
/// This is a shorthand for emitting ResourceUpdated events from builtin tools.
/// Falls back silently if AppHandle is not available (e.g., during tests).
pub fn emit_resource_updated(resource_type: &str, action: &str, resource_id: Option<String>) {
    if let Some(app_handle) = crate::state::get_app_handle() {
        let event = AgentEvent::ResourceUpdated {
            resource_type: resource_type.to_string(),
            action: action.to_string(),
            resource_id,
        };

        if let Err(error) = emit_agent_event(app_handle, event) {
            log::warn!("Failed to emit resource update event: {}", error);
        }
    } else {
        log::debug!(
            "AppHandle not available, skipping resource update event (resource_type: {}, action: {})",
            resource_type,
            action
        );
    }
}
