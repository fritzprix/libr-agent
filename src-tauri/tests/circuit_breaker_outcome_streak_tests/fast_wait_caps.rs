// Duration-mix and fast/wait overall-cap tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

// ---- Duration-mix overall cap (#2610 G3.1) ----

const FAST_MS: u64 = 50;

/// Alternating durations with an identical (call, outcome) streak: turn `i`
/// (oldest first) is slow when `i` is even.
fn alternating_duration_wait_history(count: usize) -> Vec<Message> {
    duration_mix_wait_history(count, |i| i % 2 == 0)
}

/// Nine slow turns followed by one fast turn, repeating.
fn burst_duration_wait_history(count: usize) -> Vec<Message> {
    duration_mix_wait_history(count, |i| i % 10 != 9)
}

fn duration_mix_wait_history(count: usize, slow: impl Fn(usize) -> bool) -> Vec<Message> {
    let mut messages = Vec::new();
    for i in 0..count {
        let id = format!("tc-mix-{i}");
        let duration = if slow(i) { SLOW_MS } else { FAST_MS };
        messages.push(test_message(
            &format!("assistant-mix-{i}"),
            "assistant",
            Some(vec![test_tool_call(&id, WAIT_TOOL, WAIT_ARGS)]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-mix-{i}"),
            "tool",
            None,
            Some(&id),
            Some(serde_json::json!({ "executionDurationMs": duration })),
            WAIT_OUTCOME,
            Some(false),
        ));
    }
    messages
}

#[test]
fn alternating_slow_fast_identical_calls_are_bounded_by_overall_cap() {
    // G3.1: alternating slow/fast identical calls restart both ladders forever —
    // the wait ladder only sees its newest slow run (1) and the fast ladder only
    // its newest fast run (1), so neither ever reaches its threshold. The
    // overall identical-(call, outcome) streak must still be bounded.
    assert_eq!(
        evaluate(&alternating_duration_wait_history(19), &wait_call(20), 3),
        None,
        "20th identical call (guide 10 + break 10) must not trip yet"
    );
    assert_eq!(
        evaluate(&alternating_duration_wait_history(20), &wait_call(21), 3),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "21st identical call must hard-break regardless of duration mix"
    );
}

// ---- Overall cap never overrides the fast ladder (#2610 G4.1) ----

fn evaluate_with_settings(
    messages: &[Message],
    tool_call: &ToolCall,
    threshold: usize,
    hard_break_offset: usize,
    wait: &WaitPreventionSettings,
) -> Option<CircuitBreakerAction> {
    let call_signature_by_id = build_tool_call_indices(messages);
    evaluate_circuit_breaker_action(
        messages,
        tool_call,
        &call_signature_by_id,
        threshold,
        hard_break_offset,
        wait,
    )
}

fn fast_wait_history(count: usize) -> Vec<Message> {
    duration_mix_wait_history(count, |_| false)
}

#[test]
fn pure_fast_calls_keep_configured_hard_break_above_wait_cap() {
    // G4.1: threshold 20 + offset 20 configures the hard break at 40. The
    // overall cap (guide 10 + break 10) must not hard-break this pure fast
    // streak at 21.
    let wait = WaitPreventionSettings::default();
    assert_eq!(
        evaluate_with_settings(&fast_wait_history(20), &wait_call(21), 20, 20, &wait),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 21,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "21st fast call soft-blocks; the wait cap must not hard-break it"
    );
    assert_eq!(
        evaluate_with_settings(&fast_wait_history(38), &wait_call(39), 20, 20, &wait),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 39,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
    );
    assert_eq!(
        evaluate_with_settings(&fast_wait_history(39), &wait_call(40), 20, 20, &wait),
        Some(CircuitBreakerAction::HardBreak {
            count: 40,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "the configured fast hard break (threshold + offset) still trips"
    );
}

#[test]
fn pure_fast_calls_ignore_small_wait_counts() {
    // G4.1: guide 1 + break 1 must not change fast behavior: soft-block at 3,
    // hard break at 5 with default loop settings.
    let wait = WaitPreventionSettings {
        guide_count: 1,
        break_count: 1,
        ..WaitPreventionSettings::default()
    };
    for count in [3, 4] {
        assert_eq!(
            evaluate_with_settings(
                &fast_wait_history(count - 1),
                &wait_call(count),
                3,
                2,
                &wait
            ),
            Some(CircuitBreakerAction::NaturalRecoverySuccess {
                count,
                tool_name: WAIT_TOOL.to_string(),
                args: WAIT_ARGS.to_string(),
            }),
            "fast call {count} must soft-block, not hard-break"
        );
    }
    assert_eq!(
        evaluate_with_settings(&fast_wait_history(4), &wait_call(5), 3, 2, &wait),
        Some(CircuitBreakerAction::HardBreak {
            count: 5,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
    );
}

#[test]
fn nine_slow_one_fast_identical_calls_are_bounded_by_overall_cap() {
    // G3.1: a 9-slow/1-fast cycle restarts the wait ladder every 10 calls while
    // the newest turn is fast, so the fast ladder only ever sees 1 attempt.
    assert_eq!(
        evaluate(&burst_duration_wait_history(10), &wait_call(11), 3),
        None,
        "11th identical call stays below the overall cap"
    );
    assert_eq!(
        evaluate(&burst_duration_wait_history(20), &wait_call(21), 3),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "21st identical call must hard-break even with a repeating duration mix"
    );
}
