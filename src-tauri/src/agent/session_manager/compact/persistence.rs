//! Compaction persistence for auto/manual compaction: the shared context
//! types and the module surface (issue #3669 split of this file).
//!
//! The behavior lives in purposeful submodules:
//!
//! - [`runtime`] — injectable runtime effects, production runtime, resume spawn
//! - [`tokens`] — prompt-token checkpoint maintenance on the retained tail
//! - [`retry`] — one-shot invalid-summary retry ladder (#3379)
//! - [`abort`] — empty-delta abort without persist
//! - [`persist`] — summary persistence and the post-compaction resume handoff
//!
//! This file keeps the shared `CompactSummaryPersistenceContext` /
//! `CompactSummaryPersistenceData` types and the re-export surface consumed
//! by `compact::mod` and `compact::recovery`; importers are unchanged.

use crate::agent::compaction_telemetry::CompactionTelemetryPhase;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::AgentSession;
use crate::mcp::MCPServiceProxyManager;
use crate::repositories::SessionRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

mod abort;
mod persist;
mod retry;
mod runtime;
mod tokens;

pub(super) use abort::abort_empty_delta_compaction_and_resume;
pub(super) use persist::persist_compact_summary_and_resume;
pub(super) use retry::retry_invalid_compact_summary_if_possible;
pub(super) use runtime::spawn_resume_completion;
pub use tokens::clear_message_prompt_token_checkpoint_for_testing;

pub(super) struct CompactSummaryPersistenceContext<'a> {
    /// The fields the testable path needs; declared once, in the data type.
    pub data: CompactSummaryPersistenceData<'a>,
    /// Injected production dispatcher used by the production runtime.
    pub event_dispatcher: &'a Arc<dyn AgentEventDispatcher>,
    pub session_repo: &'a Arc<dyn SessionRepository>,
    pub proxy_manager: &'a Arc<MCPServiceProxyManager>,
}

pub(super) struct CompactSummaryPersistenceData<'a> {
    pub active_sessions: &'a Arc<RwLock<HashMap<String, AgentSession>>>,
    pub session_id: &'a str,
    pub session_name: Option<String>,
    pub to_id: String,
    pub compacted_delta_count: usize,
    pub telemetry_phase: CompactionTelemetryPhase,
    pub epoch_path: Option<String>,
    pub fallback_path: Option<String>,
    pub raw_output_path: Option<String>,
}
