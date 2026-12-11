//! #3384 part A: offline perf comparison of the epoch-frozen session-context
//! deltas against the pre-#3384 lag/heartbeat send on a scripted session.
//! Split out of `request_layout_checkpoint_tests.rs` (#3393 review G1.3) so
//! every changed test file stays under 1,000 lines. Standalone binary — run
//! with `-- --nocapture` to see the table; paste it into the PR body.

use tauri_mcp_agent_lib::agent::llm::token_utils;
use tauri_mcp_agent_lib::agent::llm::{
    build_request_layout, build_request_layout_with_epoch_state,
    frozen_session_context_block_message, SessionContextEpochState, SessionContextLayoutInput,
    SessionContextSection, SessionContextSections,
};
use tauri_mcp_agent_lib::mcp::types::MCPContent;
use tauri_mcp_agent_lib::models::chat::{Message, MessageSource};

fn make_user_message(id: &str, source: Option<MessageSource>) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "user".to_string(),
        content: vec![MCPContent::Text {
            text: "hello".to_string(),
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
        created_at: 1,
        updated_at: 1,
        source,
        error: None,
        metadata: None,
    }
}

fn make_assistant_message(id: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "assistant".to_string(),
        content: vec![MCPContent::Text {
            text: "ok".to_string(),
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
        created_at: 1,
        updated_at: 1,
        source: None,
        error: None,
        metadata: None,
    }
}

fn make_tool_message(id: &str, tool_call_id: &str) -> Message {
    Message {
        id: id.to_string(),
        session_id: "session-1".to_string(),
        role: "tool".to_string(),
        content: vec![MCPContent::Text {
            text: "tool-result".to_string(),
        }],
        tool_calls: None,
        tool_call_id: Some(tool_call_id.to_string()),
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 1,
        updated_at: 1,
        source: None,
        error: None,
        metadata: None,
    }
}

/// The four builtin sections used across the epoch tests, with flexible
/// presence so removals and single-section changes are expressible.
/// Placement mirrors production (`prompt/mod.rs` volatile split): the time
/// section is the context-provider block; planning, workspace, and browser
/// are service contexts.
fn epoch_sections(
    planning: &str,
    hour: &str,
    workspace: Option<&str>,
    browser: Option<&str>,
    hook: Option<&str>,
) -> SessionContextSections {
    let mut services = vec![SessionContextSection {
        key: "planning".to_string(),
        text: planning.to_string(),
    }];
    if let Some(text) = workspace {
        services.push(SessionContextSection {
            key: "workspace".to_string(),
            text: text.to_string(),
        });
    }
    if let Some(text) = browser {
        services.push(SessionContextSection {
            key: "browser".to_string(),
            text: text.to_string(),
        });
    }
    SessionContextSections {
        hook_turn: hook.map(|text| SessionContextSection {
            key: "hook-turn".to_string(),
            text: text.to_string(),
        }),
        context_providers: Some(SessionContextSection {
            key: "hour".to_string(),
            text: hour.to_string(),
        }),
        services,
    }
}

// ---------------------------------------------------------------------------
// #3384 part A: offline perf comparison on a scripted session (13 requests).
// Run with `-- --nocapture` to see the table; paste it into the PR body.
// ---------------------------------------------------------------------------

fn long_text(prefix: &str, times: usize) -> String {
    format!(
        "{}{}",
        prefix,
        " the quick brown fox jumps over the lazy dog".repeat(times)
    )
}

fn make_assistant_reply(id: &str, text: &str) -> Message {
    let mut message = make_assistant_message(id);
    message.content = vec![MCPContent::Text {
        text: text.to_string(),
    }];
    message
}

fn make_perf_overlay_message() -> Message {
    let mut message = make_user_message(
        "compaction-instruction-perf",
        Some(MessageSource::CompactionInstruction),
    );
    message.content = vec![MCPContent::Text {
        text: long_text("compaction instruction", 6),
    }];
    message
}

/// One scripted request: the volatile sections for this turn, the messages
/// that join the history right before it (the previous provider response and
/// tool results — also the cached-baseline additions for the resend metric),
/// and the two optional compaction markers.
struct PerfStep {
    label: &'static str,
    planning: String,
    hour: String,
    workspace: Option<String>,
    browser: Option<String>,
    hook: Option<String>,
    compact_record_id: Option<String>,
    appended: Vec<Message>,
    append_overlay: bool,
    compaction_checkpoint: bool,
}

impl PerfStep {
    fn sections(&self) -> SessionContextSections {
        epoch_sections(
            &self.planning,
            &self.hour,
            self.workspace.as_deref(),
            self.browser.as_deref(),
            self.hook.as_deref(),
        )
    }
}

fn perf_step(
    label: &'static str,
    planning: String,
    hour: &str,
    workspace: Option<&str>,
    browser: Option<&str>,
    hook: Option<String>,
    compact_record_id: Option<&str>,
    appended: Vec<Message>,
) -> PerfStep {
    PerfStep {
        label,
        planning,
        hour: hour.to_string(),
        workspace: workspace.map(str::to_string),
        browser: browser.map(str::to_string),
        hook,
        compact_record_id: compact_record_id.map(str::to_string),
        appended,
        append_overlay: false,
        compaction_checkpoint: false,
    }
}

/// 13 requests covering every state change the issue asks for: planning
/// updates, a workspace update, a removed browser section, one hook turn, an
/// hour change, and one compaction (new compact record id + trailing overlay).
fn perf_script() -> Vec<PerfStep> {
    let reply = |id: &str| make_assistant_reply(id, &long_text("assistant reply", 2));
    let mut steps = vec![
        perf_step(
            "epoch start (full SC)",
            long_text("planning-v1", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![],
        ),
        perf_step(
            "no change",
            long_text("planning-v1", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a1")],
        ),
        perf_step(
            "planning update",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-a"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a2"), make_tool_message("t2", "call-2")],
        ),
        perf_step(
            "workspace update",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            Some(&long_text("browser-idle", 3)),
            None,
            None,
            vec![reply("a3")],
        ),
        perf_step(
            "browser section removed",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a4"), make_tool_message("t4", "call-4")],
        ),
        perf_step(
            "hook turn",
            long_text("planning-v2", 6),
            "10:00",
            Some("repo-b"),
            None,
            Some(long_text("hook-event", 4)),
            None,
            vec![reply("a5")],
        ),
        perf_step(
            "hour change",
            long_text("planning-v2", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a6"), make_tool_message("t6", "call-6")],
        ),
        perf_step(
            "no change",
            long_text("planning-v2", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a7")],
        ),
        perf_step(
            "planning update",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            None,
            vec![reply("a8"), make_tool_message("t8", "call-8")],
        ),
        perf_step(
            "compaction (new compact record id)",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a9")],
        ),
        perf_step(
            "no change after compaction",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-b"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a10"), make_tool_message("t10", "call-10")],
        ),
        perf_step(
            "workspace update after compaction",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-c"),
            None,
            None,
            Some("rec-2"),
            vec![reply("a11")],
        ),
        perf_step(
            "new user turn, no change",
            long_text("planning-v3", 6),
            "11:00",
            Some("repo-c"),
            None,
            None,
            Some("rec-2"),
            vec![
                reply("a12"),
                make_user_message("u2", Some(MessageSource::Ui)),
            ],
        ),
    ];
    // The compaction request simulation runs against the cache right after
    // request 9 (the last normal request before the compaction at request 10).
    steps[8].compaction_checkpoint = true;
    steps[9].append_overlay = true;
    steps
}

/// Replica of the pre-#3384 inject decision (old `request_layout.rs` at
/// origin/dev/0.9.x: `should_force_fresh_session_context` +
/// `resolve_session_context_inject`), so the table compares the old
/// lag/heartbeat send against the new epoch send on identical histories.
/// The old trim/empty guards are irrelevant here (script sections are never
/// empty), so they are left out.
fn old_inject_text(
    history: &[Message],
    current: &str,
    previous: Option<&str>,
    turns: u32,
    hook: bool,
) -> (String, bool) {
    const HEARTBEAT_TURNS: u32 = 8;
    let force_fresh = hook
        || previous.is_none()
        || !history.iter().any(|message| message.role == "assistant")
        || history
            .last()
            .is_some_and(|message| message.is_compaction_overlay_message())
        || turns >= HEARTBEAT_TURNS;
    let text = if force_fresh {
        current.to_string()
    } else {
        previous.unwrap_or(current).to_string()
    };
    (text, force_fresh)
}

fn message_key(message: &Message) -> (String, String, String) {
    let text = message
        .content
        .iter()
        .filter_map(|content| match content {
            MCPContent::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    (message.id.clone(), message.role.clone(), text)
}

/// First index where `next` diverges from the provider-cached `baseline`.
fn first_diff_index(next: &[Message], baseline: &[Message]) -> Option<usize> {
    for index in 0..next.len() {
        match baseline.get(index) {
            None => return Some(index),
            Some(previous) if message_key(&next[index]) != message_key(previous) => {
                return Some(index)
            }
            Some(_) => {}
        }
    }
    None
}

/// Tokens the provider re-processes for `layout` against its cached prefix:
/// everything from the first differing message onward.
fn resent_tokens(layout: &[Message], baseline: &[Message]) -> usize {
    match first_diff_index(layout, baseline) {
        Some(index) => layout[index..]
            .iter()
            .map(token_utils::estimate_tokens_bpe)
            .sum(),
        None => 0,
    }
}

/// #3384 part A: on a scripted 13-request session, the epoch-frozen delta
/// send re-processes at most the new delta block plus the genuinely new
/// messages, while the old lag/heartbeat arm re-sends the full session
/// context from the insertion point on every request. The compaction request
/// simulation shows the frozen-block restore (preparation.rs item 4) keeping
/// the payload on the cached prefix.
#[test]
fn epoch_frozen_deltas_reduce_resent_tokens_vs_the_old_lagged_arm() {
    const PROVIDER: &str = "openai";
    const SESSION: &str = "perf-session";
    let system = Some("stable system prompt".to_string());

    let mut history: Vec<Message> = vec![make_user_message("u1", Some(MessageSource::Ui))];
    let mut epoch_state: Option<SessionContextEpochState> = None;
    // Each arm diffs against its own provider-cached previous request (#3393
    // review G1.2): the old lag/heartbeat arm and the new epoch arm have
    // different cached layouts, so one shared baseline invalidated the
    // `old resent` column from request 3 on.
    let mut previous_layout_old: Vec<Message> = Vec::new();
    let mut previous_layout_new: Vec<Message> = Vec::new();
    let mut old_previous: Option<String> = None;
    let mut old_turns: u32 = 0;
    let mut old_hook = false;

    // (request, label, old resent, new resent, new block tokens, new SC total)
    let mut rows: Vec<(usize, &'static str, usize, usize, usize, usize)> = Vec::new();
    let mut compaction_report: Option<(usize, usize)> = None;

    for (index, step) in perf_script().into_iter().enumerate() {
        // The previous request's provider response and tool results join the
        // history and the provider-cached baseline right before this request.
        let mut added_tokens: usize = step
            .appended
            .iter()
            .map(token_utils::estimate_tokens_bpe)
            .sum();
        history.extend(step.appended.iter().cloned());
        let overlay = if step.append_overlay {
            Some(make_perf_overlay_message())
        } else {
            None
        };
        if let Some(overlay) = &overlay {
            added_tokens += token_utils::estimate_tokens_bpe(overlay);
            history.push(overlay.clone());
        }
        let mut baseline_old = previous_layout_old.clone();
        baseline_old.extend(step.appended.iter().cloned());
        let mut baseline_new = previous_layout_new.clone();
        baseline_new.extend(step.appended.iter().cloned());
        if let Some(overlay) = &overlay {
            baseline_old.push(overlay.clone());
            baseline_new.push(overlay.clone());
        }

        // Old arm: lagged/heartbeat full session context, one SC message.
        let current_text = step
            .sections()
            .render_or_none()
            .expect("script sections are never empty");
        let (old_text, old_force_fresh) = old_inject_text(
            &history,
            &current_text,
            old_previous.as_deref(),
            old_turns,
            old_hook,
        );
        let layout_old = build_request_layout(
            PROVIDER,
            SESSION,
            system.clone(),
            Some(old_text),
            history.clone(),
        );

        // New arm: epoch-frozen blocks + changed-section deltas.
        let (layout_new, outcome) = build_request_layout_with_epoch_state(
            PROVIDER,
            SESSION,
            system.clone(),
            SessionContextLayoutInput {
                sections: step.sections(),
                compact_record_id: step.compact_record_id.clone(),
                epoch: epoch_state.take(),
            },
            history.clone(),
        );
        epoch_state = Some(outcome.next_state.clone());

        // Advance both arms' state.
        old_previous = Some(current_text);
        old_turns = if old_force_fresh {
            0
        } else {
            old_turns.saturating_add(1)
        };
        old_hook = step.hook.is_some();
        previous_layout_old = layout_old.messages.clone();
        previous_layout_new = layout_new.messages.clone();

        let old_resent = resent_tokens(&layout_old.messages, &baseline_old);
        let new_resent = resent_tokens(&layout_new.messages, &baseline_new);
        rows.push((
            index + 1,
            step.label,
            old_resent,
            new_resent,
            outcome.sc_tokens_added,
            outcome.sc_tokens_total,
        ));

        // Pass rule: outside an epoch start, the new arm re-processes at most
        // the new delta block plus the genuinely new messages.
        if !outcome.new_epoch {
            assert!(
                new_resent <= outcome.sc_tokens_added + added_tokens,
                "request {} ({}): new-arm resend {} exceeds delta block {} + new messages {}",
                index + 1,
                step.label,
                new_resent,
                outcome.sc_tokens_added,
                added_tokens
            );
        }

        // Compaction request simulation against the current cache. The real
        // payload builder trims/FIFO-fits, which is out of scope here; the
        // mechanism under test is the frozen-block restore (preparation.rs
        // item 4): a head window of the history plus the compaction overlay,
        // with and without the frozen blocks whose anchors are inside it.
        if step.compaction_checkpoint {
            let state_before_compaction = outcome.next_state.clone();
            let window: Vec<Message> = history.iter().take(8).cloned().collect();
            let compaction_overlay = make_perf_overlay_message();
            let overlay_only_tokens = token_utils::estimate_tokens_bpe(&compaction_overlay);

            let mut without: Vec<Message> = window.clone();
            without.push(compaction_overlay.clone());

            let mut with: Vec<Message> = Vec::new();
            for message in &window {
                for block in &state_before_compaction.blocks {
                    if block.anchor_message_id == message.id {
                        with.push(frozen_session_context_block_message(SESSION, block));
                    }
                }
                with.push(message.clone());
            }
            with.push(compaction_overlay);

            let resent_without = resent_tokens(&without, &layout_new.messages);
            let resent_with = resent_tokens(&with, &layout_new.messages);
            compaction_report = Some((resent_without, resent_with));
            assert!(
                resent_with < resent_without,
                "the frozen-block restore must keep the compaction payload on the cached prefix"
            );
            assert_eq!(
                resent_with, overlay_only_tokens,
                "with the restore, only the compaction overlay is re-processed"
            );
        }
    }

    println!("#3384 part A - offline perf comparison (estimate_tokens_bpe, provider=openai, 13 scripted requests)");
    println!(
        "{:<4} {:<40} {:>11} {:>11} {:>10} {:>13}",
        "req", "state change", "old resent", "new resent", "new block", "new SC total"
    );
    for (request, label, old_resent, new_resent, block_tokens, sc_total) in &rows {
        println!(
            "{:<4} {:<40} {:>11} {:>11} {:>10} {:>13}",
            request, label, old_resent, new_resent, block_tokens, sc_total
        );
    }
    if let Some((resent_without, resent_with)) = compaction_report {
        println!(
            "compaction request vs last normal request: without frozen-block restore = {resent_without} tokens re-sent, with restore = {resent_with} tokens (overlay only)"
        );
    }

    let old_total: usize = rows.iter().map(|row| row.2).sum();
    let new_total: usize = rows.iter().map(|row| row.3).sum();
    assert!(
        new_total * 2 < old_total,
        "the epoch arm must resend far less in total: new={new_total}, old={old_total}"
    );
}
