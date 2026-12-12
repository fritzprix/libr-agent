// Wait-aware streak and guidance tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

#[test]
fn ten_identical_slow_waits_do_not_trip_fast_rule() {
    // 9 slow calls in history + current = 10th call: below guide_count (10).
    // Without the wait ladder the fast rule (threshold 3) would hard-break here.
    assert_eq!(
        evaluate(&slow_wait_history(9), &wait_call(10), 3),
        None,
        "identical slow waits must not use the fast-loop ladder"
    );
}

#[test]
fn eleventh_identical_slow_wait_gets_wait_guidance() {
    assert_eq!(
        evaluate(&slow_wait_history(10), &wait_call(11), 3),
        Some(CircuitBreakerAction::WaitGuidance {
            count: 11,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "the 11th identical wait call must short-circuit with scheduleCallback guidance"
    );
}

#[test]
fn twenty_first_identical_slow_wait_hard_breaks() {
    assert_eq!(
        evaluate(&slow_wait_history(20), &wait_call(21), 3),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "10 guided wait calls must hard-break on the 21st"
    );
}

#[test]
fn wait_guidance_block_extends_wait_streak() {
    // A WaitGuidance short-circuit result has no duration of its own; it must
    // keep the wait streak alive so continued polling still hard-breaks.
    let mut messages = slow_wait_history(10);
    let id = "tc-guided";
    messages.push(test_message(
        "assistant-guided",
        "assistant",
        Some(vec![test_tool_call(id, WAIT_TOOL, WAIT_ARGS)]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-guided",
        "tool",
        None,
        Some(id),
        Some(serde_json::json!({ "loopPrevention": true })),
        "Loop prevention: stop polling and schedule a callback.",
        Some(false),
    ));

    assert_eq!(
        evaluate(&messages, &wait_call(12), 3),
        Some(CircuitBreakerAction::WaitGuidance {
            count: 12,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "the guidance block itself must extend the wait streak (count 12)"
    );
}

#[test]
fn wait_streak_resets_when_outcome_changes() {
    // Same slow call but the newest result differs (background work progressed):
    // the trailing identical-outcome segment is only that one call → no guidance.
    let mut messages = slow_wait_history(9);
    let id = "tc-changed";
    messages.push(test_message(
        "assistant-changed",
        "assistant",
        Some(vec![test_tool_call(id, WAIT_TOOL, WAIT_ARGS)]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-changed",
        "tool",
        None,
        Some(id),
        Some(serde_json::json!({ "executionDurationMs": SLOW_MS })),
        "Process proc-1: finished (exit code: 0)",
        Some(false),
    ));

    assert_eq!(
        evaluate(&messages, &wait_call(11), 3),
        None,
        "a changed outcome must reset the wait streak"
    );
}

#[test]
fn fast_snapshot_polls_keep_using_fast_rule() {
    // Recorded duration below the wait threshold: byte-identical snapshot polls
    // keep the fast ladder (soft-block at threshold 3).
    let mut messages = Vec::new();
    for i in 0..2 {
        let id = format!("tc-{i}");
        messages.push(test_message(
            &format!("assistant-{i}"),
            "assistant",
            Some(vec![test_tool_call(&id, WAIT_TOOL, WAIT_ARGS)]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-{i}"),
            "tool",
            None,
            Some(&id),
            Some(serde_json::json!({ "executionDurationMs": 50 })),
            WAIT_OUTCOME,
            Some(false),
        ));
    }

    assert_eq!(
        evaluate(&messages, &wait_call(3), 3),
        Some(CircuitBreakerAction::NaturalRecoverySuccess {
            count: 3,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "fast identical polls must keep using the fast-loop ladder"
    );
}

#[test]
fn ten_slow_waits_plus_ten_guidance_blocks_hard_break_at_twenty_one() {
    // S1.4: after the 11th wait the guidance blocks themselves extend the
    // streak (neutral turns folded into slow_suffix). 10 slow waits + 10 guided
    // blocks + current = 21 → past guide 10 + break 10 → HardBreak(21).
    let mut messages = slow_wait_history(10);
    for i in 0..10 {
        let id = format!("tc-guided-{i}");
        messages.push(test_message(
            &format!("assistant-guided-{i}"),
            "assistant",
            Some(vec![test_tool_call(&id, WAIT_TOOL, WAIT_ARGS)]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-guided-{i}"),
            "tool",
            None,
            Some(&id),
            Some(serde_json::json!({ "loopPrevention": true })),
            "Loop prevention: stop polling and schedule a callback.",
            Some(false),
        ));
    }

    assert_eq!(
        evaluate(&messages, &wait_call(21), 3),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "10 slow waits + 10 guidance blocks must hard-break on the 21st identical wait"
    );
}

#[test]
fn one_trailing_fast_result_after_slow_waits_does_not_inherit_wait_streak() {
    // G1.3: 9 identical slow waits + 1 identical FAST result (same outcome,
    // below the wait threshold) + the next identical call. The fast ladder must
    // count only the trailing fast run (1 + current = 2 < threshold 3) — the
    // old behavior inherited all 10 attempts and hard-broke here.
    let mut messages = slow_wait_history(9);
    let id = "tc-fast-tail";
    messages.push(test_message(
        "assistant-fast-tail",
        "assistant",
        Some(vec![test_tool_call(id, WAIT_TOOL, WAIT_ARGS)]),
        None,
        None,
        "",
        None,
    ));
    messages.push(test_message(
        "tool-fast-tail",
        "tool",
        None,
        Some(id),
        Some(serde_json::json!({ "executionDurationMs": 50 })),
        WAIT_OUTCOME,
        Some(false),
    ));

    assert_eq!(
        evaluate(&messages, &wait_call(11), 3),
        None,
        "a single trailing fast identical result must not inherit the slow wait streak"
    );
}

#[test]
fn fast_ladder_still_fires_after_short_trailing_fast_run() {
    // G1.3 regression guard: 3 identical FAST results + current = 4 → fast
    // ladder trips exactly as before (trailing fast run is the whole streak).
    let mut messages = Vec::new();
    for i in 0..3 {
        let id = format!("tc-{i}");
        messages.push(test_message(
            &format!("assistant-{i}"),
            "assistant",
            Some(vec![test_tool_call(&id, WAIT_TOOL, WAIT_ARGS)]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-{i}"),
            "tool",
            None,
            Some(&id),
            Some(serde_json::json!({ "executionDurationMs": 50 })),
            WAIT_OUTCOME,
            Some(false),
        ));
    }

    assert_eq!(
        evaluate(&messages, &wait_call(4), 3),
        Some(CircuitBreakerAction::HardBreak {
            count: 4,
            tool_name: WAIT_TOOL.to_string(),
            args: WAIT_ARGS.to_string(),
        }),
        "pure fast streaks must keep their existing fast-ladder behavior"
    );
}
