//! The `AgentSessionManager` surface of the compact subsystem, plus the
//! runtime-only input/output token overrides.
//!
//! Manager methods delegate to the free compaction functions; the override
//! helpers read per-session runtime settings without touching persisted
//! config.

use super::compaction_flow::handle_compact_response;
use super::context::{
    get_compact_context, get_compact_context_view, save_compact_context,
    wait_for_compaction_to_settle, CompactContextView,
};
use super::recovery;
use super::types::{CompactResponseOutcome, CompactResponseParams, CompactStreamMeta};
use crate::agent::session_manager::AgentSessionManager;
use crate::agent::state::AgentSession;
use crate::repositories::CompactContextRecord;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;

/// Read the runtime-only `maxInputContext` override from `active_sessions`.
///
/// Returns `None` if the session is not in `active_sessions`, has no override,
/// or has a value of `0`.
pub async fn get_max_input_context_override(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Option<u64> {
    let active = active_sessions.read().await;
    active
        .get(session_id)
        .and_then(|session| session.max_input_context_override)
        .filter(|&tokens| tokens > 0)
        .map(|tokens| tokens as u64)
}

/// Read the runtime-only max-output-tokens override from `active_sessions`.
///
/// Returns `None` if the session is not in `active_sessions`, has no override,
/// or has a value of `0`.
pub async fn get_max_output_tokens_override(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Option<u32> {
    let active = active_sessions.read().await;
    active
        .get(session_id)
        .and_then(|session| session.max_output_tokens_override)
        .filter(|&tokens| tokens > 0)
}

impl AgentSessionManager {
    /// Get the runtime-only `maxInputContext` override for an active session.
    ///
    /// Returns `None` if the session is not active, has no override, or has `0`.
    pub async fn get_max_input_context_override(&self, session_id: &str) -> Option<u64> {
        get_max_input_context_override(&self.active_sessions, session_id).await
    }

    /// Get the runtime-only max-output-tokens override for an active session.
    ///
    /// Returns `None` if the session is not active, has no override, or has `0`.
    pub async fn get_max_output_tokens_override(&self, session_id: &str) -> Option<u32> {
        get_max_output_tokens_override(&self.active_sessions, session_id).await
    }

    /// Apply an optional session-scoped `maxInputContext` override (runtime-only).
    ///
    /// When `max_input_context` is `None`, this is a no-op. When `Some(0)`, returns
    /// an error. Used by Session API / Harbor to lower the compaction budget without
    /// mutating global UI settings.
    pub async fn set_max_input_context_override(
        &self,
        session_id: &str,
        max_input_context: Option<u64>,
    ) -> Result<(), String> {
        let Some(tokens) = max_input_context else {
            return Ok(());
        };
        if tokens == 0 {
            return Err("maxInputContext must be greater than 0".to_string());
        }
        let mut active = self.active_sessions.write().await;
        let Some(session) = active.get_mut(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };
        session.max_input_context_override = Some(tokens as usize);
        log::info!(
            "Set session maxInputContext override: session={}, value={}",
            session_id,
            tokens
        );
        Ok(())
    }

    /// Apply an optional session-scoped max-output-tokens override (runtime-only, #3342).
    ///
    /// When `max_output_tokens` is `None`, this is a no-op. When `Some(0)`, returns
    /// an error. Used by headless runs (`--max-output-tokens`) to cap one run's
    /// output without mutating the assistant config or the profile settings.
    pub async fn set_max_output_tokens_override(
        &self,
        session_id: &str,
        max_output_tokens: Option<u32>,
    ) -> Result<(), String> {
        let Some(tokens) = max_output_tokens else {
            return Ok(());
        };
        if tokens == 0 {
            return Err("maxOutputTokens must be greater than 0".to_string());
        }
        let mut active = self.active_sessions.write().await;
        let Some(session) = active.get_mut(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };
        session.max_output_tokens_override = Some(tokens);
        log::info!(
            "Set session maxOutputTokens override: session={}, value={}",
            session_id,
            tokens
        );
        Ok(())
    }

    /// Get compacted context for a session
    pub async fn get_compact_context(
        &self,
        session_id: &str,
    ) -> Result<Option<CompactContextRecord>, String> {
        get_compact_context(&self.active_sessions, session_id).await
    }

    pub async fn get_compact_context_view(
        &self,
        session_id: &str,
    ) -> Result<Option<CompactContextView>, String> {
        get_compact_context_view(&self.active_sessions, session_id).await
    }

    /// Save compacted context for a session
    pub async fn save_compact_context(
        &self,
        session_id: &str,
        record: CompactContextRecord,
    ) -> Result<(), String> {
        save_compact_context(&self.active_sessions, session_id, record).await
    }

    /// Handle a successful compact response from the frontend.
    pub async fn handle_compact_response(
        &self,
        session_id: &str,
        to_id: String,
        compacted_delta_count: usize,
        summary: String,
        stream_meta: Option<CompactStreamMeta>,
    ) -> Result<CompactResponseOutcome, String> {
        handle_compact_response(CompactResponseParams {
            active_sessions: &self.active_sessions,
            event_dispatcher: &self.events,
            session_repo: &self.session_repo,
            proxy_manager: &self.proxy_manager,
            session_id,
            to_id,
            compacted_delta_count,
            summary,
            stream_meta,
        })
        .await
    }

    /// Handle a compact error from the LLM service.
    pub async fn handle_compact_error(
        &self,
        session_id: String,
        error: crate::agent::llm::types::AgentRuntimeError,
        partial_output: Option<String>,
    ) -> Result<(), String> {
        self::recovery::handle_compact_error_with_dispatcher(
            &self.session_repo,
            &self.active_sessions,
            &self.proxy_manager,
            &self.events,
            session_id,
            error,
            partial_output,
        )
        .await
    }

    /// Trigger a non-resuming manual compaction pass for an already-active session.
    pub async fn trigger_manual_compaction(&self, session_id: &str) -> Result<bool, String> {
        crate::agent::llm::trigger_manual_compaction_for_session(
            &self.active_sessions,
            self.events.as_ref(),
            session_id,
        )
        .await
    }

    /// Wait until a session is no longer compacting.
    pub async fn wait_for_compaction_to_settle(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        wait_for_compaction_to_settle(&self.active_sessions, session_id, timeout).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::state::build_test_session;

    #[tokio::test]
    async fn test_get_max_input_context_override() {
        let mut sessions = HashMap::new();

        let mut with_value = build_test_session("set");
        with_value.max_input_context_override = Some(32_000);
        sessions.insert("set".to_string(), with_value);

        let unset = build_test_session("unset");
        sessions.insert("unset".to_string(), unset);

        let mut zero = build_test_session("zero");
        zero.max_input_context_override = Some(0);
        sessions.insert("zero".to_string(), zero);

        let active = Arc::new(RwLock::new(sessions));

        assert_eq!(
            get_max_input_context_override(&active, "set").await,
            Some(32_000)
        );
        assert_eq!(get_max_input_context_override(&active, "unset").await, None);
        assert_eq!(get_max_input_context_override(&active, "zero").await, None);
        assert_eq!(
            get_max_input_context_override(&active, "missing").await,
            None
        );
    }

    #[tokio::test]
    async fn test_get_max_output_tokens_override() {
        let mut sessions = HashMap::new();

        let mut with_value = build_test_session("set");
        with_value.max_output_tokens_override = Some(4_096);
        sessions.insert("set".to_string(), with_value);

        let unset = build_test_session("unset");
        sessions.insert("unset".to_string(), unset);

        let mut zero = build_test_session("zero");
        zero.max_output_tokens_override = Some(0);
        sessions.insert("zero".to_string(), zero);

        let active = Arc::new(RwLock::new(sessions));

        assert_eq!(
            get_max_output_tokens_override(&active, "set").await,
            Some(4_096)
        );
        assert_eq!(get_max_output_tokens_override(&active, "unset").await, None);
        assert_eq!(get_max_output_tokens_override(&active, "zero").await, None);
        assert_eq!(
            get_max_output_tokens_override(&active, "missing").await,
            None
        );
    }
}
