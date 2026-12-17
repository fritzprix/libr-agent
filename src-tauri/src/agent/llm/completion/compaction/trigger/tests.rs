use super::super::preparation::{PreparedCompactionAttempt, PreparedCompactionRequest};
use super::{
    apply_pre_compact_hook_outcome, build_pre_compact_params, estimate_post_compact_resume_tokens,
    filter_compaction_history_messages, load_merged_compaction_messages, pre_compact_trigger_label,
    search_split_candidates, CompactionRecoveryPhase, RecoveryLadderScope,
    COMPACT_SUMMARY_PLACEHOLDER_TOKENS,
};
use crate::agent::llm::types::CompactRequest;
use crate::models::chat::{Message, MessageSource};
use crate::services::hooks::{
    clear_hook_context, take_turn_hook_context, HookDecision, HookDispatchResult,
};
use std::cell::RefCell;
use std::rc::Rc;

fn fake_attempt(split_idx: usize) -> PreparedCompactionAttempt {
    PreparedCompactionAttempt {
        prepared: PreparedCompactionRequest {
            compact_event: CompactRequest {
                session_id: "s".to_string(),
                session_name: "session".to_string(),
                messages: vec![Message::new_user_message(
                    "s".to_string(),
                    "message".to_string(),
                    None,
                    None,
                )],
                to_id: format!("to-{split_idx}"),
                compacted_delta_count: 1,
                parent_request: None,
                resume_completion_after_compact: true,
            },
            started_at_ms: 0,
            current_tail_id: None,
            compacted_delta_count: 1,
            reused_prior_summary: false,
        },
        recovery_phase: CompactionRecoveryPhase::CacheAligned,
        retry_attempt: 0,
    }
}

// #3299 AC1: a CacheAligned fit on a shallower candidate must suppress the
// full ladder for every other candidate — pass 1 sweeps all candidates first.
#[tokio::test]
async fn cache_aligned_fit_suppresses_full_ladder_for_other_candidates() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let result = search_split_candidates(
        "s",
        &[10, 8, 6],
        100,
        CompactionRecoveryPhase::CacheAligned,
        |_| 50,
        |split_idx, scope| {
            let recorded = recorded.clone();
            async move {
                recorded.borrow_mut().push((split_idx, scope));
                if scope == RecoveryLadderScope::CacheAlignedOnly && split_idx == 6 {
                    return Ok(Some(fake_attempt(split_idx)));
                }
                Err("cache-aligned budget exhausted".to_string())
            }
        },
    )
    .await;

    assert_eq!(result.map(|(split_idx, _)| split_idx), Some(6));
    assert_eq!(
        *calls.borrow(),
        vec![
            (10, RecoveryLadderScope::CacheAlignedOnly),
            (8, RecoveryLadderScope::CacheAlignedOnly),
            (6, RecoveryLadderScope::CacheAlignedOnly),
        ]
    );
}

// #3299 AC2: the full ladder runs only after the CacheAligned pass fails
// for every candidate; candidates failing the resume-fit guard stay skipped.
#[tokio::test]
async fn full_ladder_pass_runs_only_after_cache_aligned_pass_fails() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let result = search_split_candidates(
        "s",
        &[10, 8],
        100,
        CompactionRecoveryPhase::CacheAligned,
        |split_idx| if split_idx == 10 { 50 } else { 500 },
        |split_idx, scope| {
            let recorded = recorded.clone();
            async move {
                recorded.borrow_mut().push((split_idx, scope));
                if scope == RecoveryLadderScope::Full {
                    return Ok(Some(fake_attempt(split_idx)));
                }
                Err("cache-aligned budget exhausted".to_string())
            }
        },
    )
    .await;

    assert_eq!(result.map(|(split_idx, _)| split_idx), Some(10));
    assert_eq!(
        *calls.borrow(),
        vec![
            (10, RecoveryLadderScope::CacheAlignedOnly),
            (10, RecoveryLadderScope::Full),
        ]
    );
}

// #3299: when every candidate no-ops in both passes, the search returns
// None after fully trying the candidate list twice.
#[tokio::test]
async fn all_noop_candidates_return_none_after_both_passes() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let result = search_split_candidates(
        "s",
        &[4, 2],
        100,
        CompactionRecoveryPhase::CacheAligned,
        |_| 10,
        |split_idx, scope| {
            let recorded = recorded.clone();
            async move {
                recorded.borrow_mut().push((split_idx, scope));
                Ok(None)
            }
        },
    )
    .await;

    assert!(result.is_none());
    assert_eq!(
        *calls.borrow(),
        vec![
            (4, RecoveryLadderScope::CacheAlignedOnly),
            (2, RecoveryLadderScope::CacheAlignedOnly),
            (4, RecoveryLadderScope::Full),
            (2, RecoveryLadderScope::Full),
        ]
    );
}

// Gatekeeper round 1 (G1.1): a session whose recovery phase already
// escalated past `CacheAligned` (provider-side retries) must not be reset
// back to `CacheAligned` — the cache-aligned pass is skipped entirely and
// a single full-ladder pass runs from the persisted phase.
#[tokio::test]
async fn escalated_recovery_phase_skips_the_cache_aligned_pass() {
    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let result = search_split_candidates(
        "s",
        &[10, 8],
        100,
        CompactionRecoveryPhase::OverflowRecovery,
        |_| 50,
        |split_idx, scope| {
            let recorded = recorded.clone();
            async move {
                recorded.borrow_mut().push((split_idx, scope));
                Ok(Some(fake_attempt(split_idx)))
            }
        },
    )
    .await;

    assert_eq!(result.map(|(split_idx, _)| split_idx), Some(10));
    assert_eq!(*calls.borrow(), vec![(10, RecoveryLadderScope::Full)]);
}

// #3374: when the summary request `[msg0..msgN, instruction]` plus the
// output reserve M cannot fit maxInputContext, the search moves to the
// next shallower candidate — the compacted range shrinks from its tail
// and the retained tail survives into the next epoch.
#[tokio::test]
async fn tail_shrinks_when_summary_request_plus_output_reserve_does_not_fit() {
    // Six ~20k-token messages; M = 32k. Sizes are measured with the same
    // estimator the production gates use, so the boundary arithmetic below
    // is exact regardless of BPE details.
    let messages: Vec<Message> = (0..6)
        .map(|idx| {
            let mut message =
                Message::new_user_message("s".to_string(), "word ".repeat(20_000), None, None);
            message.id = format!("m{idx}");
            message
        })
        .collect();
    let mut cumulative = vec![0usize; messages.len() + 1];
    for (idx, message) in messages.iter().enumerate() {
        cumulative[idx + 1] =
            cumulative[idx] + crate::agent::llm::token_utils::estimate_tokens_bpe(message);
    }
    // Scenario sanity: each message must outweigh the 1500-token
    // placeholder floor so the resume gate passes for the deep splits.
    assert!(cumulative[1] > 12_000);

    let output_reserve = 32_000usize;
    let instruction_tokens = 500usize;
    // Pin maxInputContext so the split-5 summary request lands exactly on
    // the boundary (fails, `>=`) while split 4 keeps a full message of
    // headroom (passes).
    let max_input_context = cumulative[5] + instruction_tokens + output_reserve;
    let effective_input_budget = crate::agent::llm::token_utils::calculate_effective_input_budget(
        max_input_context,
        output_reserve,
    );

    let calls = Rc::new(RefCell::new(Vec::new()));
    let recorded = calls.clone();
    let result = search_split_candidates(
        "s",
        &[6, 5, 4, 3, 2, 1],
        effective_input_budget,
        CompactionRecoveryPhase::CacheAligned,
        |split_idx| {
            estimate_post_compact_resume_tokens(
                &messages,
                split_idx,
                0,
                0,
                COMPACT_SUMMARY_PLACEHOLDER_TOKENS.max(output_reserve),
            )
        },
        |split_idx, scope| {
            let recorded = recorded.clone();
            // Mirrors the production prepare gate: preparation.rs applies
            // the output reserve to the effective input limit, so a
            // candidate fails when its summary request input + M cannot
            // fit maxInputContext.
            let exceeds_input_limit =
                cumulative[split_idx] + instruction_tokens + output_reserve >= max_input_context;
            async move {
                recorded.borrow_mut().push((split_idx, scope));
                if exceeds_input_limit {
                    return Err("compaction input + output reserve does not fit".to_string());
                }
                Ok(Some(fake_attempt(split_idx)))
            }
        },
    )
    .await;

    // Splits 6 (compact everything) and 5 fail the request gate with M
    // reserved; the search settles on the shallower split 4.
    assert_eq!(result.map(|(split_idx, _)| split_idx), Some(4));
    assert_eq!(
        *calls.borrow(),
        vec![
            (6, RecoveryLadderScope::CacheAlignedOnly),
            (5, RecoveryLadderScope::CacheAlignedOnly),
            (4, RecoveryLadderScope::CacheAlignedOnly),
        ]
    );

    // The summary request keeps the same first message as the deepest
    // candidate...
    let summary_request_ids: Vec<&str> = messages[..4]
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    assert_eq!(summary_request_ids, vec!["m0", "m1", "m2", "m3"]);
    // ...and the retained tail msg(N-K+1)..msgN = m4..m5 survives into
    // the next epoch after the summary.
    let next_epoch_tail_ids: Vec<&str> = messages[4..]
        .iter()
        .map(|message| message.id.as_str())
        .collect();
    assert_eq!(next_epoch_tail_ids, vec!["m4", "m5"]);

    // The projected next first request — [M-token summary, retained
    // tail] — plus M still fits maxInputContext.
    let projected_next_request =
        estimate_post_compact_resume_tokens(&messages, 4, 0, 0, output_reserve);
    assert!(projected_next_request < effective_input_budget);
    assert!(projected_next_request + output_reserve < max_input_context);
}

#[test]
fn pre_compact_trigger_distinguishes_auto_and_manual() {
    assert_eq!(pre_compact_trigger_label(true), "auto");
    assert_eq!(pre_compact_trigger_label(false), "manual");
}

// #3277: the PreCompact emission site must set `trigger` alongside `source`
// so the dispatched input matches PostCompact.
#[test]
fn pre_compact_input_has_source_and_trigger() {
    for trigger in ["auto", "manual"] {
        let params = build_pre_compact_params("pre-compact-input-test", trigger);
        let value = crate::services::hooks::build_envelope_value(&params);
        assert_eq!(value["source"], trigger, "source for trigger={trigger}");
        assert_eq!(value["trigger"], trigger, "trigger for trigger={trigger}");
    }
}

#[test]
fn pre_compact_queues_additional_context() {
    let sid = "pre-compact-ctx-test";
    clear_hook_context(sid);
    let outcome = HookDispatchResult {
        additional_context: vec!["preserve architecture notes".to_string()],
        decision: None,
        reason: None,
        updated_input: None,
        stop_reason: None,
        stops_processing: false,
        display_content: None,
    };
    assert!(apply_pre_compact_hook_outcome(sid, &outcome).is_ok());
    assert_eq!(
        take_turn_hook_context(sid).as_deref(),
        Some("preserve architecture notes")
    );
    clear_hook_context(sid);
}

#[test]
fn pre_compact_block_prevents_compaction_and_drops_context() {
    let sid = "pre-compact-block-test";
    clear_hook_context(sid);
    let outcome = HookDispatchResult {
        additional_context: vec!["should not be queued".to_string()],
        decision: Some(HookDecision::Block),
        reason: Some("active transaction in progress".to_string()),
        updated_input: None,
        stop_reason: None,
        stops_processing: false,
        display_content: None,
    };
    let err = apply_pre_compact_hook_outcome(sid, &outcome).unwrap_err();
    assert_eq!(err, "active transaction in progress");
    assert!(take_turn_hook_context(sid).is_none());
    clear_hook_context(sid);
}

#[test]
fn pre_compact_stop_prevents_compaction_without_pushing_model_context() {
    let sid = "pre-compact-stop-test";
    clear_hook_context(sid);
    let outcome = HookDispatchResult {
        additional_context: vec!["must not leak".to_string()],
        decision: None,
        reason: None,
        updated_input: None,
        stop_reason: Some("budget limit reached".to_string()),
        stops_processing: true,
        display_content: None,
    };
    let err = apply_pre_compact_hook_outcome(sid, &outcome).unwrap_err();
    assert_eq!(err, "budget limit reached");
    assert!(take_turn_hook_context(sid).is_none());
    clear_hook_context(sid);
}

// #3300: the compaction history must be normalized exactly like the
// normal completion path — recovery messages excluded, `@file`/`@skill`
// references resolved — so the compaction payload carries the same
// message bodies the previous completion turn sent.
#[tokio::test]
async fn load_merged_compaction_messages_matches_normal_completion_normalization() {
    use crate::agent::state::build_test_session;
    use crate::mcp::types::MCPContent;
    use crate::models::chat::{Message, MessageSource};
    use std::collections::HashMap;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn make_message(id: &str, role: &str, text: &str, source: MessageSource) -> Message {
        Message {
            id: id.to_string(),
            session_id: "norm-session".to_string(),
            role: role.to_string(),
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
            created_at: 1,
            updated_at: 1,
            source: Some(source),
            error: None,
            metadata: None,
        }
    }

    fn merged_text(message: &Message) -> String {
        message
            .content
            .iter()
            .filter_map(|content| match content {
                MCPContent::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    let session = build_test_session("norm-session");
    *session.messages.write().await = vec![
        make_message("u1", "user", "plain request", MessageSource::Ui),
        make_message("a1", "assistant", "plain reply", MessageSource::Assistant),
        make_message("r1", "user", "transient recovery", MessageSource::Recovery),
        make_message("sc1", "user", "volatile sc", MessageSource::SessionContext),
        make_message(
            "ov1",
            "user",
            "stale overlay",
            MessageSource::CompactionInstruction,
        ),
        make_message(
            "u2",
            "user",
            "see @file:missing-ref.md for details",
            MessageSource::Ui,
        ),
    ];
    let mut map = HashMap::new();
    map.insert(session.metadata.id.clone(), session);
    let active = Arc::new(RwLock::new(map));

    let (session_name, merged) = load_merged_compaction_messages(&active, "norm-session")
        .await
        .expect("load should succeed");

    assert_eq!(session_name, "norm-ses");
    let ids: Vec<&str> = merged.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, vec!["u1", "a1", "u2"]);
    assert!(merged.iter().all(|m| !m.is_recovery_message()));
    assert!(merged
        .iter()
        .all(|m| !m.is_request_layout_scaffolding_message()));
    assert!(merged.iter().all(|m| !m.is_compaction_overlay_message()));
    assert_eq!(merged_text(&merged[1]), "plain reply");

    // The `@file` reference went through the same resolver as normal
    // completions: with no session manager in a unit test the token stays
    // unresolved and receives the standard not-found notice.
    let resolved_text = merged_text(&merged[2]);
    assert!(resolved_text.contains("could not be resolved"));
    assert!(resolved_text.contains("@file:missing-ref.md"));
}

/// #3546: the durable compaction history keeps a crash-recovery tombstone —
/// it closes an orphaned tool call — and drops the transient recovery note
/// beside it, the same rule the live request snapshot applies
/// (`Message::is_llm_history_message`).
#[test]
fn compaction_history_keeps_the_tombstone_and_drops_the_recovery_note() {
    let mut user =
        Message::new_user_message("s".to_string(), "run the build".to_string(), None, None);
    user.id = "user-1".to_string();

    let mut tombstone = Message::new_user_message(
        "s".to_string(),
        "[system] Tool call did not complete (session recovered after crash.).".to_string(),
        Some(MessageSource::Recovery),
        None,
    );
    tombstone.id = "tombstone".to_string();
    tombstone.role = "tool".to_string();
    tombstone.tool_call_id = Some("call-1".to_string());

    let mut note = Message::new_user_message(
        "s".to_string(),
        "Session recovered after a crash.".to_string(),
        Some(MessageSource::Recovery),
        None,
    );
    note.id = "recovery-note".to_string();

    let kept = filter_compaction_history_messages(&[user, tombstone, note]);
    let kept_ids: Vec<&str> = kept.iter().map(|m| m.id.as_str()).collect();

    assert_eq!(kept_ids, vec!["user-1", "tombstone"]);
}
