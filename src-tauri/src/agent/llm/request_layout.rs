use crate::agent::llm::prompt::{SessionContextSection, SessionContextSections};
use crate::agent::llm::token_utils;
use crate::mcp::types::MCPContent;
use crate::models::chat::{Message, MessageSource};
use std::collections::BTreeMap;

/// XML tag wrapper to isolate volatile session context (planning, workspace state, etc.)
/// within a synthetic user message for LLMs. This is cleaner than HTML comments for parsing,
/// prevents cache churn in system prompts, and clearly scopes background reference context.
const SESSION_CONTEXT_BACKGROUND_HEADER: &str = "<session-context>";
const SESSION_CONTEXT_BACKGROUND_FOOTER: &str = "</session-context>";

/// Short non-intent framing inside the injected block (keep to one line — long
/// sermons cause per-turn re-anchoring without improving role separation).
const SESSION_CONTEXT_DISCLAIMER: &str = "Session environment state (not a user request).";

#[derive(Debug, Clone)]
pub struct RequestLayout {
    pub system_prompt: Option<String>,
    pub messages: Vec<Message>,
}

/// One frozen synthetic session-context block (#3384).
///
/// Blocks are re-inserted around their anchor message and never change, so
/// the request prefix before the newest block stays byte-identical between
/// requests and the provider prompt cache keeps hitting. Ephemeral: lives in
/// the agent session's memory, never persisted to the DB.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionContextBlock {
    /// Unique message id: provider prefix + anchor id + block index.
    pub id: String,
    /// Id of the message this block is placed relative to.
    pub anchor_message_id: String,
    /// True when the block belongs after the anchor message (Phase 2 rule 4
    /// tail placement); false places it just before its anchor.
    pub after_anchor: bool,
    /// Fully wrapped block text; re-inserted byte-identically.
    pub text: String,
}

/// Epoch-scoped session-context state (#3384). Ephemeral — not persisted to DB.
///
/// An epoch starts on the first request when one of these is true: there is no
/// stored state (new session, `AgentSession::clear`, or app restart), the
/// compact record id differs from the stored one, or a frozen block's anchor
/// message is not in the current message list (for example, after regenerate).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SessionContextEpochState {
    /// Compact record id observed at epoch start; a different id starts a new epoch.
    pub compact_record_id: Option<String>,
    /// Baseline of builtin section key → text from the last committed request.
    /// The `hook_turn` section is event data and never part of the baseline.
    pub sections: BTreeMap<String, String>,
    /// Frozen blocks in insertion order; blocks sharing an anchor keep that order.
    pub blocks: Vec<SessionContextBlock>,
}

/// Inputs for the stateful session-context layout builder (#3384).
pub struct SessionContextLayoutInput {
    /// Volatile per-turn sections as keyed sections (#3383), not a rendered string.
    pub sections: SessionContextSections,
    /// Current compact record id (None when the session has none).
    pub compact_record_id: Option<String>,
    /// Stored epoch state; None starts a new epoch.
    pub epoch: Option<SessionContextEpochState>,
}

/// Outputs of the stateful session-context layout builder (#3384).
#[derive(Debug)]
pub struct SessionContextLayoutOutcome {
    /// State the orchestration commits after the dispatch gate passes.
    pub next_state: SessionContextEpochState,
    /// True when this request started a new epoch (one full block).
    pub new_epoch: bool,
    /// Number of SC blocks present in the built request.
    pub block_count: usize,
    /// Total tokens of all SC blocks in the request (`estimate_tokens_bpe`).
    pub sc_tokens_total: usize,
    /// Tokens of the block newly added by this request (0 when none).
    pub sc_tokens_added: usize,
}

/// OpenAI-compatible custom providers use the `custom:<id>` session provider id.
pub fn is_custom_openai_compatible_provider(provider: &str) -> bool {
    provider
        .strip_prefix("custom:")
        .is_some_and(|id| !id.is_empty())
}

pub fn provider_uses_synthetic_session_context(provider: &str) -> bool {
    is_custom_openai_compatible_provider(provider)
        || matches!(
            provider,
            "openai" | "openrouter" | "fireworks" | "anthropic" | "gemini" | "ollama"
        )
}

fn provider_uses_background_reference_wrapper(provider: &str) -> bool {
    !matches!(provider, "anthropic")
}

fn synthetic_session_context_id_prefix(provider: &str) -> &str {
    if is_custom_openai_compatible_provider(provider) {
        return "custom-openai-session-context";
    }
    match provider {
        "openai" => "openai-session-context",
        "openrouter" => "openrouter-session-context",
        "fireworks" => "fireworks-session-context",
        "anthropic" => "anthropic-session-context",
        "gemini" => "gemini-session-context",
        "ollama" => "ollama-session-context",
        _ => "session-context",
    }
}

fn format_session_context_text(provider: &str, session_context: &str) -> String {
    let body = format!("{}\n\n{}", SESSION_CONTEXT_DISCLAIMER, session_context);
    if provider_uses_background_reference_wrapper(provider) {
        format!(
            "{}\n\n{}\n\n{}",
            SESSION_CONTEXT_BACKGROUND_HEADER, body, SESSION_CONTEXT_BACKGROUND_FOOTER
        )
    } else {
        // Anthropic historically omitted XML wrappers; keep the disclaimer either way.
        body
    }
}

/// End index of the durable conversation window, excluding trailing compaction overlays.
fn conversation_end_excluding_compaction_overlays(messages: &[Message]) -> usize {
    let mut end = messages.len();
    while end > 0 && messages[end - 1].is_compaction_overlay_message() {
        end -= 1;
    }
    end
}

/// Choose where to inject synthetic session context (Phase 2).
///
/// Priority:
/// 1. Keep compaction overlays last (instruction attention).
/// 2. Place context **immediately before** the latest assistant message
///    (`response(tn−1)` / in-flight tool-calling assistant) so that response
///    retains higher recency than environment telemetry.
/// 3. If there is no prior assistant (first user turn), place immediately before
///    the latest external user request so real user intent stays last.
/// 4. Otherwise append at the (pre-compaction) tail.
pub fn synthetic_session_context_insert_index(messages: &[Message]) -> usize {
    let end = conversation_end_excluding_compaction_overlays(messages);
    let window = &messages[..end];

    if let Some(assistant_idx) = window
        .iter()
        .rposition(|message| message.role == "assistant")
    {
        return assistant_idx;
    }

    if end > 0 && messages[end - 1].is_external_request_message() {
        return end - 1;
    }

    end
}

/// Builtin sections (context providers + services) as a key → text map.
///
/// The `hook_turn` section is event data: it is never part of the diff
/// baseline (#3384).
fn builtin_section_map(sections: &SessionContextSections) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(section) = &sections.context_providers {
        map.insert(section.key.clone(), section.text.clone());
    }
    for section in &sections.services {
        map.insert(section.key.clone(), section.text.clone());
    }
    map
}

/// Delta block body for a non-epoch request: only the changed builtin
/// sections, one `- <key>: none` line per removed section, and the turn hook
/// context when present. `None` means there is nothing to add (#3384).
fn delta_block_body(
    sections: &SessionContextSections,
    baseline: &BTreeMap<String, String>,
) -> Option<String> {
    let current = builtin_section_map(sections);
    let has_changes = current
        .iter()
        .any(|(key, text)| baseline.get(key) != Some(text));
    let removed_keys: Vec<&String> = baseline
        .keys()
        .filter(|key| !current.contains_key(*key))
        .collect();
    let hook_turn = sections.hook_turn.clone();
    if !has_changes && removed_keys.is_empty() && hook_turn.is_none() {
        return None;
    }

    let partial = SessionContextSections {
        hook_turn,
        context_providers: sections
            .context_providers
            .as_ref()
            .filter(|section| baseline.get(&section.key) != Some(&section.text))
            .cloned(),
        services: sections
            .services
            .iter()
            .filter(|section| baseline.get(&section.key) != Some(&section.text))
            .cloned()
            .collect(),
    };
    let mut body = partial.render();
    for key in removed_keys {
        if !body.is_empty() {
            body.push('\n');
        }
        body.push_str(&format!("- {key}: none"));
    }
    if body.trim().is_empty() {
        None
    } else {
        Some(body)
    }
}

/// Build the synthetic message for a frozen block whose id and wrapped text
/// are already final. Used for re-insertion on normal requests and by the
/// compaction preparation so both reproduce the cached block byte-identically.
pub fn frozen_session_context_block_message(
    session_id: &str,
    block: &SessionContextBlock,
) -> Message {
    session_context_block_message(session_id, &block.id, &block.text)
}

fn session_context_block_message(session_id: &str, block_id: &str, text: &str) -> Message {
    let now = chrono::Utc::now().timestamp_millis();
    Message {
        id: block_id.to_string(),
        session_id: session_id.to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: text.to_string(),
        }],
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
        created_at: now,
        updated_at: now,
        source: Some(MessageSource::SessionContext),
        error: None,
        metadata: None,
    }
}

/// Re-insert the epoch-frozen session-context blocks (#3384) around their
/// anchor messages, byte-identical to the last request: a block with
/// `after_anchor == false` lands just before its anchor, one with
/// `after_anchor == true` just after it (Phase 2 rule 4 tail placement).
/// Blocks sharing an anchor keep their stored order; blocks whose anchor is
/// not in `messages` are dropped — the anchor and its block leave the prefix
/// together. An empty message list leads with the blocks (epoch-start
/// "system" anchor case).
///
/// Shared by [`build_request_layout_with_epoch_state`] and the compaction
/// preparation so both reproduce the same cached block placement.
pub fn reinsert_frozen_session_context_blocks(
    session_id: &str,
    blocks: &[SessionContextBlock],
    messages: Vec<Message>,
) -> Vec<Message> {
    if blocks.is_empty() {
        return messages;
    }
    let block_messages: Vec<Message> = blocks
        .iter()
        .map(|block| frozen_session_context_block_message(session_id, block))
        .collect();
    if messages.is_empty() {
        return block_messages;
    }
    let mut out: Vec<Message> = Vec::with_capacity(messages.len() + block_messages.len());
    for message in messages {
        for (index, block) in blocks.iter().enumerate() {
            if !block.after_anchor && block.anchor_message_id == message.id {
                out.push(block_messages[index].clone());
            }
        }
        let message_id = message.id.clone();
        out.push(message);
        for (index, block) in blocks.iter().enumerate() {
            if block.after_anchor && block.anchor_message_id == message_id {
                out.push(block_messages[index].clone());
            }
        }
    }
    out
}

/// Build the provider request layout. Stateless: inserts one full SC block
/// (synthetic providers) or merges the full current SC into the last user
/// message (other providers). Prefer
/// [`build_request_layout_with_epoch_state`] from the live completion path.
pub fn build_request_layout(
    provider: &str,
    session_id: &str,
    system_prompt: Option<String>,
    session_context: Option<String>,
    messages: Vec<Message>,
) -> RequestLayout {
    let sections = SessionContextSections {
        context_providers: session_context.map(|text| SessionContextSection {
            key: "session-context".to_string(),
            text,
        }),
        ..SessionContextSections::default()
    };
    build_request_layout_with_epoch_state(
        provider,
        session_id,
        system_prompt,
        SessionContextLayoutInput {
            sections,
            compact_record_id: None,
            epoch: None,
        },
        messages,
    )
    .0
}

/// Build request layout with epoch-frozen session-context blocks (#3384) and
/// return the next epoch state plus per-request layout stats.
///
/// - New epoch (no state, changed compact record id, or a missing block
///   anchor): clear the old blocks and insert one block with the full SC.
/// - Later request: diff the builtin sections against the stored baseline;
///   insert one delta block only when a section changed, a section was
///   removed, or a hook turn context is present.
/// - Every frozen block is re-inserted just before its anchor message, so the
///   prefix before the newest block stays byte-identical between requests.
/// - Non-synthetic providers keep the merge path with the full current SC
///   (no lag) and never store blocks.
pub fn build_request_layout_with_epoch_state(
    provider: &str,
    session_id: &str,
    system_prompt: Option<String>,
    input: SessionContextLayoutInput,
    mut messages: Vec<Message>,
) -> (RequestLayout, SessionContextLayoutOutcome) {
    let SessionContextLayoutInput {
        sections,
        compact_record_id,
        epoch,
    } = input;
    let current_rendered = sections.render_or_none();
    let builtin = builtin_section_map(&sections);

    if !provider_uses_synthetic_session_context(provider) {
        // Merge path: the full current SC joins the last real user message
        // (or the system prompt when there is none). No lag, no frozen blocks.
        let Some(session_context) = current_rendered else {
            return (
                RequestLayout {
                    system_prompt,
                    messages,
                },
                SessionContextLayoutOutcome {
                    next_state: SessionContextEpochState::default(),
                    new_epoch: false,
                    block_count: 0,
                    sc_tokens_total: 0,
                    sc_tokens_added: 0,
                },
            );
        };
        let framed_context = format_session_context_text(provider, &session_context);
        let mut merged = false;
        for message in messages.iter_mut().rev() {
            if message.role == "user" && !message.is_internal_synthetic_user_message() {
                let mut new_content = vec![MCPContent::Text {
                    text: framed_context.clone(),
                }];
                new_content.append(&mut message.content);
                message.content = new_content;
                merged = true;
                break;
            }
        }

        let system_prompt = if !merged {
            Some(
                [system_prompt, Some(framed_context)]
                    .into_iter()
                    .flatten()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n\n"),
            )
            .filter(|prompt| !prompt.is_empty())
        } else {
            system_prompt
        };

        return (
            RequestLayout {
                system_prompt,
                messages,
            },
            SessionContextLayoutOutcome {
                next_state: SessionContextEpochState::default(),
                new_epoch: false,
                block_count: 0,
                sc_tokens_total: 0,
                sc_tokens_added: 0,
            },
        );
    }

    let new_epoch = match &epoch {
        None => true,
        Some(state) => {
            state.compact_record_id != compact_record_id
                || state.blocks.iter().any(|block| {
                    !messages
                        .iter()
                        .any(|message| message.id == block.anchor_message_id)
                })
        }
    };
    let mut state = epoch.unwrap_or_default();

    let mut new_block: Option<SessionContextBlock> = None;
    if new_epoch {
        // First request of an epoch: one full block, old blocks cleared.
        state.blocks.clear();
        if let Some(text) = current_rendered {
            new_block = Some(make_session_context_block(
                provider, &messages, &text, &state,
            ));
        }
    } else if let Some(body) = delta_block_body(&sections, &state.sections) {
        new_block = Some(make_session_context_block(
            provider, &messages, &body, &state,
        ));
    }
    state.compact_record_id = compact_record_id;
    state.sections = builtin;
    let had_new_block = new_block.is_some();
    if let Some(block) = new_block {
        state.blocks.push(block);
    }

    // Re-insert every frozen block around its anchor message. Epoch
    // validation above guarantees each anchor exists in `messages` (or the
    // message list is empty, where blocks simply lead).
    let block_messages: Vec<Message> = state
        .blocks
        .iter()
        .map(|block| frozen_session_context_block_message(session_id, block))
        .collect();
    let sc_tokens_total: usize = block_messages
        .iter()
        .map(token_utils::estimate_tokens_bpe)
        .sum();
    let sc_tokens_added = if had_new_block {
        block_messages
            .last()
            .map(token_utils::estimate_tokens_bpe)
            .unwrap_or(0)
    } else {
        0
    };
    let block_count = state.blocks.len();
    let out_messages = reinsert_frozen_session_context_blocks(session_id, &state.blocks, messages);

    (
        RequestLayout {
            system_prompt,
            messages: out_messages,
        },
        SessionContextLayoutOutcome {
            next_state: state,
            new_epoch,
            block_count,
            sc_tokens_total,
            sc_tokens_added,
        },
    )
}

/// Create the block for `body`, anchored where the Phase 2 placement rule
/// picks (just before that message, or after it for the rule 4 tail case),
/// with a unique id (prefix + anchor id + block index).
fn make_session_context_block(
    provider: &str,
    messages: &[Message],
    body: &str,
    state: &SessionContextEpochState,
) -> SessionContextBlock {
    let insert_idx = synthetic_session_context_insert_index(messages);
    let (anchor_id, after_anchor) = if insert_idx < messages.len() {
        (messages[insert_idx].id.clone(), false)
    } else if insert_idx > 0 {
        // Rule 4 tail placement: the block belongs after the last message.
        (messages[insert_idx - 1].id.clone(), true)
    } else {
        ("system".to_string(), false)
    };
    let block_index = state
        .blocks
        .iter()
        .filter(|block| block.anchor_message_id == anchor_id)
        .count();
    SessionContextBlock {
        id: format!(
            "{}-{}-{}",
            synthetic_session_context_id_prefix(provider),
            anchor_id,
            block_index
        ),
        anchor_message_id: anchor_id,
        after_anchor,
        text: format_session_context_text(provider, body),
    }
}

pub fn select_last_submitted_input_message_id(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|message| !message.is_internal_synthetic_user_message())
        .or_else(|| messages.last())
        .map(|message| message.id.clone())
}
