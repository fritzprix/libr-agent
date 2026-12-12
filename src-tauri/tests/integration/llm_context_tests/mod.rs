use serde_json::json;
use std::collections::HashMap;
use tauri_mcp_agent_lib::agent::compaction_text::{
    is_compaction_artifact_line, sanitize_compaction_semantic_text,
};
use tauri_mcp_agent_lib::agent::llm::completion::{
    advance_compaction_overflow_recovery_step_for_testing, apply_compaction_retry_budget,
    build_checkpoint_backoff_split_candidates_for_testing,
    build_compact_summary_message_for_messages, build_compact_summary_text,
    build_compaction_preservation_hints, build_compaction_request_payload_for_testing,
    build_compaction_request_payload_with_planning_for_testing,
    build_overflow_recovery_compaction_messages,
    derive_tail_recompaction_recovery_plan_for_testing,
    estimate_post_compact_resume_tokens_for_testing,
    find_preflight_compactable_end_exclusive_for_testing, find_resume_fit_split_idx_for_testing,
    fit_compaction_request_messages_to_limit, has_prompt_checkpoint_compaction_target,
    inspect_compaction_payload, merge_consecutive_user_messages, normalize_request_messages,
    preview_preflight_compaction_selection, resolve_context_management_settings,
    resolve_preserved_calibration_ratio, select_resume_fit_compaction_split_for_testing,
    should_skip_same_tail_compaction, uses_compaction_strategy, CompactionPlanningSeeds,
};
use tauri_mcp_agent_lib::agent::llm::context_selector::*;
use tauri_mcp_agent_lib::agent::llm::token_utils::*;
use tauri_mcp_agent_lib::agent::llm::types::CompactionParentRequest;
use tauri_mcp_agent_lib::agent::session_manager::{
    build_compaction_hard_fallback_summary_for_testing, clamp_compact_summary_to_context_limit,
    clear_message_prompt_token_checkpoint_for_testing,
    compaction_fallback_artifact_relative_path_for_testing, validate_compact_summary_for_testing,
};
use tauri_mcp_agent_lib::agent::state::CompactionRecoveryPhase;
use tauri_mcp_agent_lib::agent::types::{ToolCall as AgentToolCall, ToolCallFunction};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::{Message, MessageSource};
use tauri_mcp_agent_lib::repositories::CompactContextRecord;

const TEST_SESSION_ID: &str = "test-session";

struct TestMessageBuilder {
    message: Message,
}

impl TestMessageBuilder {
    fn new(id: &str, role: &str) -> Self {
        Self {
            message: Message {
                id: id.to_string(),
                session_id: TEST_SESSION_ID.to_string(),
                role: role.to_string(),
                content: Vec::new(),
                tool_calls: None,
                tool_call_id: None,
                is_streaming: None,
                thinking: None,
                thinking_signature: None,
                assistant_id: None,
                attachments: None,
                tool_use: None,
                usage: None,
                prompt_tokens: None,
                created_at: 0,
                updated_at: 0,
                source: None,
                error: None,
                metadata: None,
            },
        }
    }

    fn text(mut self, text: &str) -> Self {
        self.message.content = vec![MCPContent::Text {
            text: text.to_string(),
        }];
        self
    }

    fn source(mut self, source: MessageSource) -> Self {
        self.message.source = Some(source);
        self
    }

    fn prompt_tokens(mut self, prompt_tokens: i64) -> Self {
        self.message.prompt_tokens = Some(prompt_tokens);
        self
    }

    fn completion_tokens(mut self, completion_tokens: usize) -> Self {
        let mut usage = self.message.usage.unwrap_or_else(|| json!({}));
        if let Some(object) = usage.as_object_mut() {
            object.insert("completionTokens".to_string(), json!(completion_tokens));
        }
        self.message.usage = Some(usage);
        self
    }

    fn build(self) -> Message {
        self.message
    }
}

fn make_message(id: &str, role: &str, text: &str) -> Message {
    TestMessageBuilder::new(id, role).text(text).build()
}

fn make_message_simple(role: &str, text: &str) -> Message {
    make_message(&format!("msg-{}", text.len()), role, text)
}

fn text_content_parts(message: &Message) -> Vec<&str> {
    message
        .content
        .iter()
        .filter_map(|part| match part {
            MCPContent::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn make_compact_summary_message(id: &str, role: &str, text: &str) -> Message {
    TestMessageBuilder::new(id, role)
        .text(text)
        .source(MessageSource::CompactSummary)
        .build()
}

fn make_compaction_instruction_message(id: &str, text: &str) -> Message {
    TestMessageBuilder::new(id, "user")
        .text(text)
        .source(MessageSource::CompactionInstruction)
        .build()
}

// Scenario modules (#3438): each sibling shares the harness above through
// `use super::*`.
mod message_selection;
mod overflow_recovery;
mod preservation_hints;
mod prompt_anchor_calibration;
mod resume_fit;
mod split_index_and_payload;
mod tool_chain_normalization;
mod trim_and_summary;
