use tauri_mcp_agent_lib::agent::llm::types::{AgentRuntimeError, AgentRuntimeErrorType};
use tauri_mcp_agent_lib::agent::session_manager::should_retry_budget_related_blocking_compaction;
use tauri_mcp_agent_lib::agent::state::{
    CompactionKind, CompactionPhase, CompactionRecoveryPhase, InFlightCompaction,
};

#[test]
fn preflight_context_limit_failure_is_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

/// #3377: a provider context overflow arrives as `ContextLimitError` with the
/// executor HTTP code, so the ladder steps the compaction budget.
#[test]
fn provider_context_overflow_is_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    // What `runtime_error` produces for `ErrorKind::ContextOverflow`: the
    // provider's overflow message and the executor HTTP code.
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "LLM provider returned HTTP 400: {\"error\":{\"code\":400,\"message\":\"request (518 tokens) exceeds the available context size (512 tokens), try increasing it\",\"type\":\"exceed_context_size_error\"}}",
    )
    .with_code("RUST_EXECUTOR_HTTP");

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

/// #3377: the message-substring ladder steps are gone. An unclassified
/// `AiServiceError` whose wording only looks like an overflow no longer steps
/// the compaction ladder.
#[test]
fn overflow_wording_without_a_classification_is_not_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "LLM provider returned HTTP 503: maximum context length exceeded somewhere upstream",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn empty_compaction_response_is_retryable_before_degraded_tools() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "compact() received an empty response from streamChat",
    );

    assert!(should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn invalid_context_state_is_not_budget_retryable() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "This session needs a larger context limit. Open Settings, raise Max Input Context, then try again.",
    )
    .with_code("INVALID_CONTEXT_STATE");

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn degraded_tool_phase_stops_retrying_preflight_compaction() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::DegradedTools,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::ContextLimitError,
        "Prompt too long: 146228 tokens exceeds max context window of 131072 tokens",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}

#[test]
fn degraded_tool_phase_does_not_retry_empty_compaction_response() {
    let snapshot = tauri_mcp_agent_lib::agent::state::CompactionSnapshot {
        phase: CompactionPhase::InFlight(InFlightCompaction {
            kind: CompactionKind::Preflight,
            current_tail_id: Some("tail".to_string()),
            started_at_ms: 1234,
        }),
        last_compacted_tail_id: Some("tail".to_string()),
        retry_attempt: 0,
        recovery_phase: CompactionRecoveryPhase::DegradedTools,
        summary_retry_count: 0,
    };
    let error = AgentRuntimeError::new(
        AgentRuntimeErrorType::AiServiceError,
        "compact() received an empty response from streamChat",
    );

    assert!(!should_retry_budget_related_blocking_compaction(
        &snapshot, &error
    ));
}
