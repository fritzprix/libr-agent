// Output reserve, retry budget, tail recompaction, and overflow recovery ladder tests split out of the single-file module (#3438).
use super::*;

// #3374: the reserve is the max output tokens M the request will send — the
// configured override verbatim, with no 8192 fallback cap. The
// completion-measured path (reserve = latest observed completion) is gone:
// measured completions under-reserve whenever the model answers below the cap.
#[tokio::test]
async fn test_derive_measured_output_tokens_reserve_returns_configured_tokens_uncapped() {
    assert_eq!(
        derive_measured_output_tokens_reserve(Some(4096)).await,
        4096
    );
    assert_eq!(
        derive_measured_output_tokens_reserve(Some(16_384)).await,
        16_384
    );
    assert_eq!(
        derive_measured_output_tokens_reserve(Some(32_000)).await,
        32_000
    );
}

// #3374 acceptance: for M = 8192 and M = 32000, a normal request and a
// summary request are allowed only when input + M < maxInputContext. Both
// request types send the `defaultMaxOutputTokens` settings row when no
// override is configured, so the reserve falls back to that row.
#[tokio::test]
async fn test_output_reserve_budget_invariant_with_configured_max_output_tokens() {
    use tauri_mcp_agent_lib::repositories::{SettingsRepository as _, SqliteSettingsRepository};
    use tauri_mcp_agent_lib::set_settings_repository;

    // Isolated test environment with a settings row, as the existing tests use.
    let db = crate::common::setup_test_db_with_migrations().await;
    let repo = SqliteSettingsRepository::new(db);
    set_settings_repository(repo.clone());
    let max_input_context = 100_000usize;

    for m in [8_192u32, 32_000u32] {
        let m_usize = m as usize;
        repo.set("advancedSettings", json!({ "defaultMaxOutputTokens": m }))
            .await
            .expect("set advancedSettings row");

        // A normal request without an assistant/session override and the
        // summary request both send `defaultMaxOutputTokens`; a configured
        // override wins when set.
        assert_eq!(derive_measured_output_tokens_reserve(None).await, m_usize);
        assert_eq!(
            derive_measured_output_tokens_reserve(Some(m)).await,
            m_usize
        );
        assert_eq!(
            derive_measured_output_tokens_reserve(Some(4_096)).await,
            4_096
        );

        // Budget invariant: allowed only when input + M < maxInputContext.
        let budget = calculate_effective_input_budget(max_input_context, m_usize);
        assert_eq!(budget, max_input_context - m_usize);
        for input in [budget - 1, budget, budget + 1] {
            let allowed = input < budget; // the runtime gate is strict
            let fits_input_limit = input + m_usize < max_input_context;
            assert_eq!(allowed, fits_input_limit);
        }
    }

    // Restore the default row so parallel tests reading the global settings
    // repository see the same values as with no row present.
    repo.set("advancedSettings", json!({}))
        .await
        .expect("reset advancedSettings row");
}

#[test]
fn test_tail_recompaction_recovery_plan_targets_latest_request_block_after_incremental_noop() {
    let messages = vec![
        make_message("m0", "assistant", "older 0"),
        make_message("m1", "assistant", "older 1"),
        make_message("m2", "assistant", "older 2"),
        make_message("m3", "assistant", "older 3"),
        make_message("m4", "assistant", "post-summary delta"),
        TestMessageBuilder::new("m5", "user")
            .text("latest user request")
            .source(MessageSource::Ui)
            .build(),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m3".to_string(),
        condensed_count: Some(4),
        summary: "Existing summary".to_string(),
        created_at: 123,
    };

    let plan =
        derive_tail_recompaction_recovery_plan_for_testing(&messages, Some(&compact_record), 2)
            .expect("oversize no-op should force tail re-compaction before latest request");

    assert_eq!(plan.compacted_to_idx, 3);
    assert_eq!(plan.first_delta_message_idx, 4);
    assert_eq!(plan.latest_request_start_idx, 5);
    assert_eq!(plan.fallback_split_idx, 5);
}

#[test]
fn test_tail_recompaction_recovery_plan_returns_none_when_latest_request_is_already_only_tail() {
    let messages = vec![
        make_message("m0", "assistant", "older 0"),
        TestMessageBuilder::new("m1", "user")
            .text("latest user request")
            .source(MessageSource::Ui)
            .build(),
    ];
    let compact_record = CompactContextRecord {
        id: "compact-1".to_string(),
        session_id: TEST_SESSION_ID.to_string(),
        to_id: "m0".to_string(),
        condensed_count: Some(1),
        summary: "Existing summary".to_string(),
        created_at: 123,
    };

    let plan =
        derive_tail_recompaction_recovery_plan_for_testing(&messages, Some(&compact_record), 1);

    assert!(plan.is_none());
}

#[test]
fn test_compaction_parent_request_does_not_serialize_internal_session_context() {
    let request = CompactionParentRequest {
        model: "gpt-4o".to_string(),
        provider: "openai".to_string(),
        system_prompt: Some("Stable prompt".to_string()),
        session_context: Some("volatile session context".to_string()),
        available_tools: None,
    };

    let serialized = serde_json::to_value(&request).expect("request should serialize");

    assert_eq!(serialized["model"], "gpt-4o");
    assert_eq!(serialized["provider"], "openai");
    assert_eq!(serialized["systemPrompt"], "Stable prompt");
    assert!(serialized.get("sessionContext").is_none());
}

#[test]
fn test_apply_compaction_retry_budget_progressively_reduces_limit() {
    assert_eq!(apply_compaction_retry_budget(128_000, 0), 128_000);
    assert_eq!(apply_compaction_retry_budget(128_000, 1), 108_800);
    assert_eq!(apply_compaction_retry_budget(128_000, 2), 89_600);
    assert_eq!(apply_compaction_retry_budget(128_000, 3), 70_400);
    assert_eq!(apply_compaction_retry_budget(512, 3), 512);
}

#[test]
fn test_retry_budget_applies_after_output_reserve_budgeting() {
    let safe_input_limit = 128_000;
    let output_reserve = 24_000;

    let effective_budget = calculate_effective_input_budget(safe_input_limit, output_reserve);
    let retry_budget = apply_compaction_retry_budget(effective_budget, 1);

    assert_eq!(effective_budget, 104_000);
    assert_eq!(retry_budget, 88_400);
}

#[test]
fn test_compaction_overflow_recovery_ladder_progresses_from_budget_to_recovery_to_degraded_tools() {
    assert_eq!(
        advance_compaction_overflow_recovery_step_for_testing(
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::CacheAligned,
            0,
        ),
        Some((
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::CacheAligned,
            1,
        ))
    );
    assert_eq!(
        advance_compaction_overflow_recovery_step_for_testing(
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::CacheAligned,
            3,
        ),
        Some((
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::OverflowRecovery,
            0,
        ))
    );
    assert_eq!(
        advance_compaction_overflow_recovery_step_for_testing(
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::OverflowRecovery,
            0,
        ),
        Some((
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::DegradedTools,
            0,
        ))
    );
    assert_eq!(
        advance_compaction_overflow_recovery_step_for_testing(
            tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase::DegradedTools,
            0,
        ),
        None
    );
}

#[test]
fn test_overflow_recovery_preserves_latest_real_ui_request_summary_and_full_surviving_body() {
    let summary = make_compact_summary_message("m0", "assistant", "previous summary");
    let mut synthetic = make_message("m1", "user", "synthetic session context");
    synthetic.source = Some(MessageSource::SessionContext);
    let older = make_message("m2", "assistant", "older assistant context");
    let mut latest_request = make_message("m3", "user", "latest real request from ui");
    latest_request.source = Some(MessageSource::Ui);
    let fresh_assistant = make_message("m4", "assistant", "fresh assistant context");
    let instruction = make_compaction_instruction_message("m5", "compact this safely");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            synthetic,
            older,
            latest_request.clone(),
            fresh_assistant.clone(),
            instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery payload should fit");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&latest_request.id.as_str()));
    assert!(selected_ids.contains(&fresh_assistant.id.as_str()));
    assert!(selected_ids.contains(&instruction.id.as_str()));
    assert!(!selected_ids.contains(&"m1"));
}

#[test]
fn test_overflow_recovery_filters_scaffolding_and_preserves_tail_instruction_shape() {
    let summary = make_compact_summary_message("m0", "assistant", "previous summary");

    let mut session_context = make_message("m1", "user", "volatile session context");
    session_context.source = Some(MessageSource::SessionContext);

    let old_instruction = make_compaction_instruction_message("m2", "stale compaction overlay");

    let mut latest_request = make_message("m3", "user", "latest real request from ui");
    latest_request.source = Some(MessageSource::Ui);

    let fresh_assistant = make_message("m4", "assistant", "fresh assistant context");
    let tail_instruction = make_compaction_instruction_message("m5", "current compaction overlay");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            session_context,
            old_instruction,
            latest_request.clone(),
            fresh_assistant.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery payload should preserve compaction shape");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();

    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&latest_request.id.as_str()));
    assert!(selected_ids.contains(&fresh_assistant.id.as_str()));
    assert!(!selected_ids.contains(&"m1"));
    assert!(!selected_ids.contains(&"m2"));
    assert_eq!(
        selected.last().map(|message| message.id.as_str()),
        Some("m5")
    );
}

#[test]
fn test_compaction_payload_diagnostics_capture_final_input_shape() {
    let summary = make_compact_summary_message("m0", "assistant", "previous summary");

    let mut latest_request = make_message("m1", "user", "latest real request from ui");
    latest_request.source = Some(MessageSource::Ui);

    let fresh_assistant = make_message("m2", "assistant", "fresh assistant context");
    let tail_instruction = make_compaction_instruction_message("m3", "current compaction overlay");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            latest_request.clone(),
            fresh_assistant.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery payload should fit");

    let diagnostics = inspect_compaction_payload(&selected);

    assert_eq!(diagnostics.total_messages, 4);
    assert_eq!(diagnostics.body_message_count, 3);
    assert_eq!(diagnostics.raw_delta_message_count, 2);
    assert_eq!(diagnostics.compact_summary_count, 1);
    assert_eq!(diagnostics.compaction_instruction_count, 1);
    assert_eq!(diagnostics.scaffolding_count, 0);
    assert_eq!(diagnostics.external_request_count, 1);
    assert_eq!(diagnostics.latest_external_request_message_ids, vec!["m1"]);

    let latest_request_entry = diagnostics
        .messages
        .iter()
        .find(|message| message.id == "m1")
        .expect("latest request entry should exist");
    assert_eq!(latest_request_entry.source, "ui");
    assert!(latest_request_entry
        .flags
        .contains(&"external_request".to_string()));

    let instruction_entry = diagnostics
        .messages
        .iter()
        .find(|message| message.id == "m3")
        .expect("instruction entry should exist");
    assert!(instruction_entry
        .flags
        .contains(&"compaction_instruction".to_string()));
}

#[test]
fn test_overflow_recovery_reduces_active_body_with_fifo_semantics() {
    let summary = make_compact_summary_message("m0", "assistant", &"summary context ".repeat(600));
    let older = make_message("m1", "assistant", &"older assistant context ".repeat(300));
    let mut latest_request = make_message("m2", "user", "latest real request from ui");
    latest_request.source = Some(MessageSource::Ui);
    let fresh_assistant = make_message("m3", "assistant", "fresh assistant context");
    let tail_instruction = make_compaction_instruction_message("m4", "current compaction overlay");

    let limit = calculate_conservative_preflight_prompt_tokens(
        &[
            summary.clone(),
            latest_request.clone(),
            fresh_assistant.clone(),
            tail_instruction.clone(),
        ],
        10,
        5,
        None,
    ) + 1;

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            older,
            latest_request.clone(),
            fresh_assistant.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        limit,
        10,
        5,
    )
    .expect("overflow recovery should keep the latest request and freshest active suffix");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&latest_request.id.as_str()));
    assert!(selected_ids.contains(&fresh_assistant.id.as_str()));
    assert!(selected_ids.contains(&tail_instruction.id.as_str()));
    assert!(!selected_ids.contains(&"m1"));
}

#[test]
fn test_overflow_recovery_allows_no_external_user_anchor_when_body_fits() {
    let summary = make_compact_summary_message("m0", "assistant", "previous summary");
    let mut assistant = make_message("m1", "assistant", "assistant-only continuation");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        },
    }]);
    let mut tool = make_message("m2", "tool", "tool output");
    tool.tool_call_id = Some("call-1".to_string());
    let tail_instruction = make_compaction_instruction_message("m3", "current compaction overlay");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            assistant.clone(),
            tool.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery should support sessions without external user anchor");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&assistant.id.as_str()));
    assert!(selected_ids.contains(&tool.id.as_str()));
    assert_eq!(
        selected.last().map(|message| message.id.as_str()),
        Some(tail_instruction.id.as_str())
    );
}

#[test]
fn test_overflow_recovery_uses_compact_summary_active_request_as_workflow_anchor() {
    let summary = make_compact_summary_message(
        "m0",
        "assistant",
        "### Stable Context\n- Existing project context\n\n### Active Request\n- Fix SDL2 compatibility in doom-engine build\n\n### Next Actions\n- Rebuild and verify runtime",
    );
    let mut assistant = make_message("m1", "assistant", "assistant-only continuation");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        },
    }]);
    let mut tool = make_message("m2", "tool", "tool output");
    tool.tool_call_id = Some("call-1".to_string());
    let tail_instruction = make_compaction_instruction_message("m3", "current compaction overlay");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            assistant.clone(),
            tool.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery should use compact summary Active Request as workflow anchor");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&assistant.id.as_str()));
    assert!(selected_ids.contains(&tool.id.as_str()));
    assert_eq!(
        selected.last().map(|message| message.id.as_str()),
        Some(tail_instruction.id.as_str())
    );
}

#[test]
fn test_overflow_recovery_accepts_plain_active_request_heading_as_workflow_anchor() {
    let summary = make_compact_summary_message(
        "m0",
        "assistant",
        "Stable Context:\n- Existing project context\n\nActive Request:\n- Fix SDL2 compatibility in doom-engine build\n\nNext Actions:\n- Rebuild and verify runtime",
    );
    let mut assistant = make_message("m1", "assistant", "assistant-only continuation");
    assistant.tool_calls = Some(vec![AgentToolCall {
        id: "call-1".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        },
    }]);
    let mut tool = make_message("m2", "tool", "tool output");
    tool.tool_call_id = Some("call-1".to_string());
    let tail_instruction = make_compaction_instruction_message("m3", "current compaction overlay");

    let selected = build_overflow_recovery_compaction_messages(
        &[
            summary.clone(),
            assistant.clone(),
            tool.clone(),
            tail_instruction.clone(),
        ],
        "openai",
        10_000,
        0,
        0,
    )
    .expect("overflow recovery should accept flexible Active Request headings");

    let selected_ids = selected
        .iter()
        .map(|message| message.id.as_str())
        .collect::<Vec<_>>();
    assert!(selected_ids.contains(&summary.id.as_str()));
    assert!(selected_ids.contains(&assistant.id.as_str()));
    assert!(selected_ids.contains(&tool.id.as_str()));
    assert_eq!(
        selected.last().map(|message| message.id.as_str()),
        Some(tail_instruction.id.as_str())
    );
}

#[test]
fn test_internal_synthetic_user_message_uses_compaction_instruction_id_fallback() {
    let synthetic = make_message(
        "compaction-instruction-legacy",
        "user",
        "Synthetic compaction prompt",
    );

    assert!(synthetic.is_internal_synthetic_user_message());
    assert!(!synthetic.is_external_request_message());
}
