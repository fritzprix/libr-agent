// Wait-aware batch ladder tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

// ---- Wait-aware batch loop prevention (#2610) ----

/// `count` identical 2-call wait batches; the first result of each batch
/// recorded a slow duration (≥ wait threshold), which marks the batch a wait.
fn slow_wait_batch_history(count: usize) -> Vec<Message> {
    let mut messages = Vec::new();
    for i in 0..count {
        let id_a = format!("tc-{i}a");
        let id_b = format!("tc-{i}b");
        messages.push(test_message(
            &format!("assistant-{i}"),
            "assistant",
            Some(vec![
                test_tool_call(
                    &id_a,
                    "workspace__waitForProcess",
                    r#"{"processId":"proc-1","timeout":10}"#,
                ),
                test_tool_call(&id_b, "agent__checkSession", r#"{"sessionId":"s-1"}"#),
            ]),
            None,
            None,
            "",
            None,
        ));
        messages.push(test_message(
            &format!("tool-{i}a"),
            "tool",
            None,
            Some(&id_a),
            Some(serde_json::json!({ "executionDurationMs": 12_000 })),
            "Process proc-1: running",
            Some(false),
        ));
        messages.push(test_message(
            &format!("tool-{i}b"),
            "tool",
            None,
            Some(&id_b),
            None,
            "Session s-1: running",
            Some(false),
        ));
    }
    messages
}

#[test]
fn identical_slow_wait_batches_skip_fast_rule_below_guide_count() {
    // 5 slow batches + current = 6th: the fast rule (threshold 3, hard at 5)
    // would have hard-broken; the wait ladder passes instead.
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &slow_wait_batch_history(5),
            &current_wait_batch(""),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        None,
        "identical slow wait batches must skip the fast-loop ladder"
    );
}

#[test]
fn identical_slow_wait_batches_guide_at_eleventh_and_break_at_twenty_first() {
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &slow_wait_batch_history(10),
            &current_wait_batch("11"),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::WaitGuidance {
            count: 11,
            tool_name: "workspace__waitForProcess".to_string(),
            args: r#"{"processId":"proc-1","timeout":10}"#.to_string(),
        }),
        "the 11th identical slow wait batch must guide to a scheduled callback"
    );

    assert_eq!(
        evaluate_batch_circuit_breaker(
            &slow_wait_batch_history(20),
            &current_wait_batch("21"),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: "workspace__waitForProcess".to_string(),
            args: r#"{"processId":"proc-1","timeout":10}"#.to_string(),
        }),
        "continued guided wait batches must hard-break at the 21st"
    );
}

#[test]
fn wait_batch_hard_break_reached_for_large_non_default_counts() {
    // S1.2: guide 40 + break 30 → hard break at the 71st identical wait batch.
    // With the old fixed 32-batch scan cap the streak under-counts to 33 and
    // the ladder never trips; the scanner must scan far enough back.
    let wait = WaitPreventionSettings {
        wait_duration_ms: 10_000,
        guide_count: 40,
        break_count: 30,
    };
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &slow_wait_batch_history(70),
            &current_wait_batch("71"),
            3,
            2,
            &wait,
        ),
        Some(CircuitBreakerAction::HardBreak {
            count: 71,
            tool_name: "workspace__waitForProcess".to_string(),
            args: r#"{"processId":"proc-1","timeout":10}"#.to_string(),
        }),
        "the batch scanner must reach the hard break for non-default guide/break counts"
    );
}

#[tokio::test]
async fn preprocess_mixed_wait_batch_owned_by_batch_ladder_across_turns() {
    // G1.2: a mixed batch (slow `waitForProcess` + fast `checkSession`) repeated
    // across turns must be owned entirely by the batch wait ladder. The fast
    // member must not be fast-blocked per-tool on turns 3..=10 (the old
    // per-tool/batch disagreement), and the 11th batch guides both members.
    let session_id = "mixed-wait-batch-ladder-session";
    let active_sessions = ensure_active_sessions();
    let mut history: Vec<Message> = Vec::new();

    for turn in 0..=10 {
        {
            let mut sessions = active_sessions.write().await;
            sessions.insert(
                session_id.to_string(),
                build_active_session(session_id, history.clone()),
            );
        }

        let current = current_wait_batch(&format!("-{turn}"));
        let mut assistant_message = test_message(
            &format!("assistant-{turn}"),
            "assistant",
            Some(current.clone()),
            None,
            None,
            "",
            None,
        );

        let preprocess_result = preprocess_assistant_tool_calls_for_testing(
            &active_sessions,
            session_id,
            &mut assistant_message,
        )
        .await;

        assert!(preprocess_result.forced_stop.is_none());

        if turn < 10 {
            assert!(
                preprocess_result.loop_prevention_short_circuits.is_empty(),
                "turn {}: repeated wait-batch members must not be fast-blocked per-tool",
                turn + 1,
            );

            // Feed this turn's results back: one slow wait + one fast identical poll.
            history.push(assistant_message);
            history.push(test_message(
                &format!("tool-{turn}a"),
                "tool",
                None,
                Some(&format!("tc-cur-{turn}a")),
                Some(serde_json::json!({ "executionDurationMs": 12_000 })),
                "Process proc-1: running",
                Some(false),
            ));
            history.push(test_message(
                &format!("tool-{turn}b"),
                "tool",
                None,
                Some(&format!("tc-cur-{turn}b")),
                None,
                "Session s-1: running",
                Some(false),
            ));
        } else {
            assert_eq!(
                preprocess_result.loop_prevention_short_circuits.len(),
                2,
                "the 11th identical wait batch must short-circuit both members",
            );
            // Batch guidance cites the batch's first call as representative
            // for every member (same as RepeatedBatchSequence guidance).
            for tool_call in &current {
                let short_circuit = preprocess_result
                    .loop_prevention_short_circuits
                    .get(&tool_call.id)
                    .unwrap_or_else(|| panic!("{} must be short-circuited", tool_call.id));
                assert_eq!(short_circuit.kind, LoopPreventionKind::WaitGuidance);
                assert_eq!(short_circuit.tool_name, "workspace__waitForProcess");
                assert_eq!(short_circuit.count, 11);
            }
        }
    }
}

#[test]
fn alternating_slow_fast_identical_batches_are_bounded_by_overall_cap() {
    // G3.1 for batches: only durations alternate — fingerprint and outcome are
    // identical across every batch, so each ladder only ever sees a 1-batch
    // trailing run. The overall streak must still be bounded.
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &duration_mix_batch_history(19, |i| i % 2 == 0),
            &current_wait_batch("20"),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        None,
        "the 20th identical batch (guide 10 + break 10) must not trip yet"
    );
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &duration_mix_batch_history(20, |i| i % 2 == 0),
            &current_wait_batch("21"),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        Some(CircuitBreakerAction::HardBreak {
            count: 21,
            tool_name: "workspace__waitForProcess".to_string(),
            args: r#"{"processId":"proc-1","timeout":10}"#.to_string(),
        }),
        "the 21st identical batch must hard-break regardless of duration mix"
    );
}
