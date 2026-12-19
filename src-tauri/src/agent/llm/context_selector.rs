use crate::agent::llm::token_utils;
use crate::mcp::types::MCPContent;
use crate::models::chat::Message;

const CONTEXT_FIT_TRUNCATION_NOTICE: &str = "\n\n...[truncated for context fit]...\n\n";
const CONTEXT_FIT_TRUNCATION_SCALES: [f64; 6] = [0.5, 0.35, 0.25, 0.15, 0.1, 0.05];
const MIN_CONTEXT_FIT_SIDE_CHARS: usize = 48;

fn provider_requires_tool_chain_cleanup(provider_id: &str) -> bool {
    crate::agent::llm::request_layout::is_custom_openai_compatible_provider(provider_id)
        || ["anthropic", "gemini", "openai", "openrouter", "groq"].contains(&provider_id)
}

/// Calculates the split index for compaction.
/// Returns the earliest unresolved assistant tool-call boundary, or `messages.len()`
/// when the stack contains no in-flight tool chains. This prevents async compaction
/// from swallowing an assistant tool-call message and leaving future tool results
/// orphaned behind the compact summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionSplitDiagnostics {
    pub split_idx: usize,
    pub first_unresolved_owner_index: Option<usize>,
    pub first_unresolved_owner_id: Option<String>,
    pub first_unresolved_tool_call_count: usize,
}

pub(crate) fn inspect_compaction_split_boundary(
    messages: &[Message],
) -> CompactionSplitDiagnostics {
    use std::collections::HashMap;

    let mut tool_call_owner: HashMap<String, usize> = HashMap::new();
    let mut open_tool_counts: HashMap<usize, usize> = HashMap::new();

    for (idx, msg) in messages.iter().enumerate() {
        if msg.role == "assistant" {
            if let Some(tool_calls) = &msg.tool_calls {
                if !tool_calls.is_empty() {
                    open_tool_counts.insert(idx, tool_calls.len());
                    for tool_call in tool_calls {
                        tool_call_owner.insert(tool_call.id.clone(), idx);
                    }
                }
            }
            continue;
        }

        if msg.role != "tool" {
            continue;
        }

        let Some(tool_call_id) = &msg.tool_call_id else {
            continue;
        };

        let Some(owner_idx) = tool_call_owner.remove(tool_call_id) else {
            continue;
        };

        if let Some(open_count) = open_tool_counts.get_mut(&owner_idx) {
            *open_count = open_count.saturating_sub(1);
            if *open_count == 0 {
                open_tool_counts.remove(&owner_idx);
            }
        }
    }

    let first_unresolved_owner_index = open_tool_counts.keys().min().copied();

    CompactionSplitDiagnostics {
        split_idx: first_unresolved_owner_index.unwrap_or(messages.len()),
        first_unresolved_owner_index,
        first_unresolved_owner_id: first_unresolved_owner_index
            .and_then(|idx| messages.get(idx))
            .map(|message| message.id.clone()),
        first_unresolved_tool_call_count: first_unresolved_owner_index
            .and_then(|idx| open_tool_counts.get(&idx).copied())
            .unwrap_or(0),
    }
}

pub fn find_compaction_split_index(messages: &[Message]) -> usize {
    inspect_compaction_split_boundary(messages).split_idx
}

/// Whether a message still carries something for the model after its
/// `tool_calls` / `tool_use` blocks were stripped (#3546). Blank text and
/// blank thinking count as no content, exactly as the MCP content parts do.
fn retains_content(message: &Message) -> bool {
    if message
        .thinking
        .as_deref()
        .is_some_and(|thinking| !thinking.trim().is_empty())
    {
        return true;
    }
    message.content.iter().any(|part| match part {
        MCPContent::Text { text } => !text.trim().is_empty(),
        MCPContent::Thinking { thinking, .. } => !thinking.trim().is_empty(),
        _ => true,
    })
}

/// Removes incomplete tool chains.
/// An incomplete chain is a `tool_calls` message without its corresponding `tool` result message.
pub fn remove_incomplete_tool_chains(messages: Vec<Message>) -> Vec<Message> {
    use std::collections::{HashMap, HashSet};

    let mut tool_use_ids = HashSet::new();
    let mut completed_tool_use_ids = HashSet::new();
    let mut tool_call_owner_indices = HashMap::new();
    let mut unresolved_owner_counts = HashMap::new();
    let mut first_orphan_tool_index: Option<usize> = None;

    // First pass: collect all tool call IDs
    for (idx, msg) in messages.iter().enumerate() {
        if msg.role == "assistant" {
            if let Some(tool_calls) = &msg.tool_calls {
                for tc in tool_calls {
                    tool_use_ids.insert(tc.id.clone());
                    tool_call_owner_indices.insert(tc.id.clone(), idx);
                    *unresolved_owner_counts.entry(idx).or_insert(0usize) += 1;
                }
            }
        }
    }

    // Second pass: collect the IDs of tool calls that have a corresponding result
    for (idx, msg) in messages.iter().enumerate() {
        if msg.role == "tool" {
            if let Some(tool_call_id) = &msg.tool_call_id {
                if tool_use_ids.contains(tool_call_id) {
                    completed_tool_use_ids.insert(tool_call_id.clone());
                    if let Some(owner_idx) = tool_call_owner_indices.get(tool_call_id) {
                        if let Some(open_count) = unresolved_owner_counts.get_mut(owner_idx) {
                            *open_count = open_count.saturating_sub(1);
                            if *open_count == 0 {
                                unresolved_owner_counts.remove(owner_idx);
                            }
                        }
                    }
                } else if first_orphan_tool_index.is_none() {
                    first_orphan_tool_index = Some(idx);
                }
            }
        }
    }

    let first_unstable_index = unresolved_owner_counts
        .keys()
        .copied()
        .chain(first_orphan_tool_index)
        .min();

    let Some(first_unstable_index) = first_unstable_index else {
        return messages;
    };

    // Third pass: build the result array, filtering out incomplete chains
    let mut result = Vec::with_capacity(messages.len());
    for (idx, msg) in messages.into_iter().enumerate() {
        if idx < first_unstable_index {
            result.push(msg);
            continue;
        }

        if msg.role == "assistant" {
            if let Some(tool_calls) = &msg.tool_calls {
                let completed_tool_calls: Vec<_> = tool_calls
                    .iter()
                    .filter(|tc| completed_tool_use_ids.contains(&tc.id))
                    .cloned()
                    .collect();

                if !completed_tool_calls.is_empty() {
                    let mut processed_msg = msg.clone();
                    processed_msg.tool_calls = Some(completed_tool_calls);
                    result.push(processed_msg);
                } else {
                    // None of its tool calls resolved. Stripping them can leave an
                    // empty assistant turn, and a request that ends on one makes
                    // chat templates emit EOS immediately (#3546), so keep the
                    // message only when text, thinking, or attachments survive.
                    let mut processed_msg = msg.clone();
                    processed_msg.tool_calls = None;
                    processed_msg.tool_use = None;
                    if retains_content(&processed_msg) {
                        result.push(processed_msg);
                    }
                }
            } else {
                result.push(msg); // No tool calls, keep as is
            }
        } else if msg.role == "tool" {
            if let Some(tool_call_id) = &msg.tool_call_id {
                if completed_tool_use_ids.contains(tool_call_id) {
                    result.push(msg);
                }
            } else {
                result.push(msg); // Tool message without ID? keep it.
            }
        } else {
            // Keep all other messages
            result.push(msg);
        }
    }

    result
}

pub fn batch_tool_calls_in_messages(
    messages: &[Message],
    max_tool_calls_per_message: usize,
) -> Vec<Message> {
    let max_tool_calls = if max_tool_calls_per_message < 1 {
        4
    } else {
        max_tool_calls_per_message
    };

    let mut result = Vec::new();
    let mut processed_message_ids = std::collections::HashSet::new();

    for msg in messages {
        if processed_message_ids.contains(&msg.id) {
            continue;
        }

        let has_many_tool_calls = msg.role == "assistant"
            && msg.tool_calls.as_ref().map(|tc| tc.len()).unwrap_or(0) > max_tool_calls
            && msg.thinking_signature.is_none();

        if has_many_tool_calls {
            processed_message_ids.insert(msg.id.clone());

            let tool_calls = msg.tool_calls.as_ref().unwrap();
            let batches: Vec<_> = tool_calls.chunks(max_tool_calls).collect();
            let total_batches = batches.len();

            for (batch_index, batch) in batches.into_iter().enumerate() {
                let mut batch_msg = msg.clone();
                batch_msg.id = format!("{}_batch_{}", msg.id, batch_index);
                batch_msg.tool_calls = Some(batch.to_vec());

                if batch_index > 0 {
                    batch_msg.content = vec![crate::mcp::types::MCPContent::Text {
                        text: format!(
                            "[Continuing tool calls - Batch {}/{}]",
                            batch_index + 1,
                            total_batches
                        ),
                    }];
                    batch_msg.thinking_signature = None;
                }

                result.push(batch_msg.clone());

                // Find and add corresponding tool responses
                let tool_call_ids: std::collections::HashSet<_> =
                    batch.iter().map(|tc| tc.id.clone()).collect();

                let batch_responses: Vec<_> = messages
                    .iter()
                    .filter(|m| {
                        m.role == "tool"
                            && m.tool_call_id
                                .as_ref()
                                .map(|id| tool_call_ids.contains(id))
                                .unwrap_or(false)
                    })
                    .cloned()
                    .collect();

                for r in &batch_responses {
                    processed_message_ids.insert(r.id.clone());
                }

                result.extend(batch_responses);
            }
        } else {
            result.push(msg.clone());
            processed_message_ids.insert(msg.id.clone());
        }
    }

    result
}

pub fn select_recent_messages_fifo(
    messages: &[Message],
    provider_id: &str,
    max_messages: usize,
    max_tool_calls_per_message: usize,
) -> Vec<Message> {
    if max_messages == 0 {
        return Vec::new();
    }

    let batched_messages = batch_tool_calls_in_messages(messages, max_tool_calls_per_message);
    let start_idx = batched_messages.len().saturating_sub(max_messages);
    let selected = batched_messages[start_idx..].to_vec();

    let adjusted = if provider_requires_tool_chain_cleanup(provider_id) {
        remove_incomplete_tool_chains(selected)
    } else {
        selected
    };

    if adjusted.is_empty() {
        if let Some(latest_non_tool) = batched_messages.iter().rev().find(|msg| msg.role != "tool")
        {
            return vec![latest_non_tool.clone()];
        }
    }

    adjusted
}

pub fn trim_messages_to_fit_conservative_limit(
    messages: &[Message],
    provider_id: &str,
    safe_input_token_limit: usize,
    system_prompt_tokens: usize,
    tools_tokens: usize,
    fallback_calibration_ratio: Option<f64>,
) -> Vec<Message> {
    let mut trimmed = messages.to_vec();

    while !trimmed.is_empty() {
        let conservative_total = token_utils::calculate_conservative_preflight_prompt_tokens(
            &trimmed,
            system_prompt_tokens,
            tools_tokens,
            fallback_calibration_ratio,
        );

        if conservative_total < safe_input_token_limit {
            break;
        }

        if trimmed.len() == 1 {
            break;
        }

        trimmed.remove(0);

        if provider_requires_tool_chain_cleanup(provider_id) {
            trimmed = remove_incomplete_tool_chains(trimmed);
        }
    }

    trimmed
}

fn can_truncate_message_for_context_fit(message: &Message) -> bool {
    matches!(message.role.as_str(), "user" | "tool")
        && message.content.iter().any(|part| {
            matches!(
                part,
                crate::mcp::types::MCPContent::Text { text, .. } if !text.trim().is_empty()
            )
        })
}

fn truncate_text_middle(text: &str, keep_ratio: f64) -> Option<String> {
    let total_chars = text.chars().count();
    let notice_chars = CONTEXT_FIT_TRUNCATION_NOTICE.chars().count();
    let requested_chars = ((total_chars as f64) * keep_ratio).floor() as usize;
    let min_visible_chars = MIN_CONTEXT_FIT_SIDE_CHARS.saturating_mul(2);
    let visible_chars = requested_chars.max(min_visible_chars).min(total_chars);

    if total_chars <= visible_chars.saturating_add(notice_chars) {
        return None;
    }

    let head_chars = visible_chars / 2;
    let tail_chars = visible_chars.saturating_sub(head_chars);
    let head_end = byte_index_after_n_chars(text, head_chars);
    let tail_start = byte_index_after_n_chars(text, total_chars.saturating_sub(tail_chars));
    let head = &text[..head_end];
    let tail = &text[tail_start..];

    Some(format!("{}{}{}", head, CONTEXT_FIT_TRUNCATION_NOTICE, tail))
}

fn byte_index_after_n_chars(text: &str, char_count: usize) -> usize {
    if char_count == 0 {
        return 0;
    }

    text.char_indices()
        .nth(char_count)
        .map(|(index, _)| index)
        .unwrap_or(text.len())
}

fn truncate_message_for_context_fit(message: &Message, keep_ratio: f64) -> Option<Message> {
    if !can_truncate_message_for_context_fit(message) {
        return None;
    }

    let mut truncated_message = message.clone();
    let mut changed = false;

    truncated_message.content = message
        .content
        .iter()
        .map(|part| match part {
            crate::mcp::types::MCPContent::Text { text } => {
                if let Some(truncated_text) = truncate_text_middle(text, keep_ratio) {
                    changed = true;
                    crate::mcp::types::MCPContent::Text {
                        text: truncated_text,
                    }
                } else {
                    part.clone()
                }
            }
            _ => part.clone(),
        })
        .collect();

    changed.then_some(truncated_message)
}

pub fn truncate_single_oversized_message_to_fit_conservative_limit(
    messages: &[Message],
    safe_input_token_limit: usize,
    system_prompt_tokens: usize,
    tools_tokens: usize,
    fallback_calibration_ratio: Option<f64>,
) -> Vec<Message> {
    if messages.len() != 1 {
        return messages.to_vec();
    }

    let original_message = &messages[0];
    if !can_truncate_message_for_context_fit(original_message) {
        return messages.to_vec();
    }

    let mut best_candidate = messages.to_vec();

    for keep_ratio in CONTEXT_FIT_TRUNCATION_SCALES {
        let Some(candidate) = truncate_message_for_context_fit(original_message, keep_ratio) else {
            continue;
        };
        let candidate_messages = vec![candidate];
        let original_bpe = token_utils::estimate_tokens_bpe(original_message);
        let candidate_bpe = token_utils::estimate_tokens_bpe(&candidate_messages[0]);
        let conservative_total = token_utils::calculate_conservative_preflight_prompt_tokens(
            &candidate_messages,
            system_prompt_tokens,
            tools_tokens,
            fallback_calibration_ratio,
        );

        log::info!(
            "✂️ Truncated oversized single message for context fit: role={}, keep_ratio={:.2}, original_bpe={}, candidate_bpe={}, conservative_total={}, limit={}",
            original_message.role,
            keep_ratio,
            original_bpe,
            candidate_bpe,
            conservative_total,
            safe_input_token_limit
        );

        best_candidate = candidate_messages;
        if conservative_total < safe_input_token_limit {
            break;
        }
    }

    best_candidate
}

#[cfg(test)]
mod tests {
    use super::remove_incomplete_tool_chains;
    use crate::agent::types::{ToolCall, ToolCallFunction};
    use crate::mcp::types::MCPContent;
    use crate::models::chat::{Message, MessageSource};

    fn message(id: &str, role: &str, content: Vec<MCPContent>) -> Message {
        Message {
            id: id.to_string(),
            session_id: "s".to_string(),
            role: role.to_string(),
            content,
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
        }
    }

    fn tool_call(id: &str) -> ToolCall {
        ToolCall {
            id: id.to_string(),
            r#type: "function".to_string(),
            function: ToolCallFunction {
                name: "workspace__runPowerShell".to_string(),
                arguments: "{}".to_string(),
            },
        }
    }

    fn ids(messages: &[Message]) -> Vec<&str> {
        messages.iter().map(|m| m.id.as_str()).collect()
    }

    /// #3546: an assistant turn whose only tool call never resolved carries no
    /// content once the chain is stripped. Keeping it puts an empty assistant
    /// message at the end of the request, which makes the model answer nothing.
    #[test]
    fn an_assistant_message_emptied_by_stripping_is_dropped() {
        let mut assistant = message("assistant", "assistant", vec![]);
        assistant.tool_calls = Some(vec![tool_call("call-1")]);

        let result = remove_incomplete_tool_chains(vec![
            message("user", "user", vec![MCPContent::Text { text: "go".into() }]),
            assistant,
        ]);

        assert_eq!(ids(&result), vec!["user"]);
    }

    /// The same turn keeps its text: only the unresolved tool call is stripped.
    #[test]
    fn an_assistant_message_with_text_survives_stripping() {
        let mut assistant = message(
            "assistant",
            "assistant",
            vec![MCPContent::Text {
                text: "running it".to_string(),
            }],
        );
        assistant.tool_calls = Some(vec![tool_call("call-1")]);

        let result = remove_incomplete_tool_chains(vec![assistant]);

        assert_eq!(ids(&result), vec!["assistant"]);
        assert_eq!(result[0].tool_calls, None);
        assert_eq!(result[0].tool_use, None);
    }

    /// A completed chain is untouched, while a later assistant turn whose only
    /// call is unresolved and whose text is blank is still dropped (#3546
    /// treats whitespace as no content).
    #[test]
    fn a_completed_chain_is_kept_and_a_blank_unresolved_turn_is_dropped() {
        let mut completed = message("assistant-done", "assistant", vec![]);
        completed.tool_calls = Some(vec![tool_call("call-1")]);
        let mut result_message =
            message("tool", "tool", vec![MCPContent::Text { text: "ok".into() }]);
        result_message.tool_call_id = Some("call-1".to_string());

        let mut orphan = message(
            "assistant-orphan",
            "assistant",
            vec![MCPContent::Text {
                text: "   ".to_string(),
            }],
        );
        orphan.tool_calls = Some(vec![tool_call("call-2")]);

        let result = remove_incomplete_tool_chains(vec![completed, result_message, orphan]);

        assert_eq!(ids(&result), vec!["assistant-done", "tool"]);
    }

    /// #3546: the crash-recovery tombstone closes the orphaned call, so the
    /// request keeps a paired chain instead of an empty assistant turn. The
    /// snapshot filter is the production predicate, not a copy of it.
    #[test]
    fn a_crash_tombstone_keeps_the_tool_chain_paired() {
        let mut assistant = message("assistant", "assistant", vec![]);
        assistant.tool_calls = Some(vec![tool_call("call-1")]);
        let mut tombstone = message(
            "tombstone",
            "tool",
            vec![MCPContent::Text {
                text: "[system] Tool call did not complete (session recovered after crash)."
                    .to_string(),
            }],
        );
        tombstone.tool_call_id = Some("call-1".to_string());
        tombstone.source = Some(MessageSource::Recovery);

        let kept: Vec<Message> = vec![assistant, tombstone]
            .into_iter()
            .filter(|m| m.is_llm_history_message())
            .collect();
        let result = remove_incomplete_tool_chains(kept);

        assert_eq!(ids(&result), vec!["assistant", "tombstone"]);
        assert_eq!(result[0].tool_calls.as_ref().map(|c| c.len()), Some(1));
    }

    /// A transient recovery note is not a tombstone, so the snapshot drops it
    /// and the assistant turn it orphaned goes with it (#3546).
    #[test]
    fn a_transient_recovery_note_does_not_keep_an_emptied_turn() {
        let mut assistant = message("assistant", "assistant", vec![]);
        assistant.tool_calls = Some(vec![tool_call("call-1")]);
        let mut note = message(
            "recovery-note",
            "user",
            vec![MCPContent::Text {
                text: "Session recovered after a crash.".to_string(),
            }],
        );
        note.source = Some(MessageSource::Recovery);

        let kept: Vec<Message> = vec![assistant, note]
            .into_iter()
            .filter(|m| m.is_llm_history_message())
            .collect();
        let result = remove_incomplete_tool_chains(kept);

        assert_eq!(ids(&result), Vec::<&str>::new());
    }

    /// #3546 G1.2: a whitespace-only `thinking` block is no more content than
    /// blank text, so the emptied turn is still dropped; real thinking keeps it.
    #[test]
    fn a_blank_thinking_block_is_not_content() {
        let mut blank = message("assistant-blank", "assistant", vec![]);
        blank.tool_calls = Some(vec![tool_call("call-1")]);
        blank.thinking = Some("   ".to_string());

        let mut real = message("assistant-real", "assistant", vec![]);
        real.tool_calls = Some(vec![tool_call("call-2")]);
        real.thinking = Some("weighing the options".to_string());

        let result = remove_incomplete_tool_chains(vec![blank, real]);

        assert_eq!(ids(&result), vec!["assistant-real"]);
    }
}
