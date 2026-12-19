//! Compaction response protocol types.
//!
//! `CompactStreamMeta` describes what the provider stream exposed about the
//! compaction call; `CompactResponseParams`/`CompactResponseOutcome` carry a
//! compaction response into and out of `handle_compact_response`.

use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// What the frontend stream exposed about the compaction call; every field is
/// absent for providers that do not report it.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactStreamMeta {
    pub finish_reason: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    /// Prompt tokens the provider served from its prompt cache (#3298), so
    /// compaction cache hits are observable in the completion log.
    pub cached_prompt_tokens: Option<u64>,
}

impl CompactStreamMeta {
    pub(super) fn hit_output_cap(&self) -> bool {
        matches!(self.finish_reason.as_deref(), Some("length" | "max_tokens"))
    }

    pub(super) fn describe_usage(&self) -> String {
        let part = |label: &str, value: Option<u64>| value.map(|v| format!("{label}={v}"));
        let parts = [
            part("prompt", self.prompt_tokens),
            part("completion", self.completion_tokens),
            part("total", self.total_tokens),
            part("cached", self.cached_prompt_tokens),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        if parts.is_empty() {
            "unknown".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// Validation error marking a summary the provider cut at its output cap (#3375).
/// A cut summary can pass text validation while missing its tail, so it is never
/// stored; the exact text is the marker `retry_invalid_compact_summary_if_possible`
/// matches to skip re-sending the same deterministic request.
pub(super) const OUTPUT_CAP_SUMMARY_ERROR: &str =
    "Compaction summary was cut by the provider output cap; it is not stored and the request is not repeated.";

pub struct CompactResponseParams<'a> {
    pub active_sessions: &'a Arc<RwLock<HashMap<String, AgentSession>>>,
    pub event_dispatcher: &'a Arc<dyn AgentEventDispatcher>,
    pub session_repo: &'a Arc<dyn SessionRepository>,
    pub proxy_manager: &'a Arc<MCPServiceProxyManager>,
    pub session_id: &'a str,
    pub to_id: String,
    pub compacted_delta_count: usize,
    pub summary: String,
    pub stream_meta: Option<CompactStreamMeta>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CompactResponseOutcome {
    pub retried: bool,
}
