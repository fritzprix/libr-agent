// Fast/wait batch overall-cap tests.
//
// Test bodies moved verbatim from the former monolith (#3444).
use super::harness::*;

// ---- Overall cap never overrides the fast batch ladder (#2610 G4.1) ----

const WAIT_BATCH_TOOL: &str = "workspace__waitForProcess";
const WAIT_BATCH_ARGS: &str = r#"{"processId":"proc-1","timeout":10}"#;

fn fast_batch_action(
    history: usize,
    threshold: usize,
    hard_break_offset: usize,
    wait: &WaitPreventionSettings,
) -> Option<CircuitBreakerAction> {
    evaluate_batch_circuit_breaker(
        &duration_mix_batch_history(history, |_| false),
        &current_wait_batch(&(history + 1).to_string()),
        threshold,
        hard_break_offset,
        wait,
    )
}

fn batch_sequence(count: usize) -> Option<CircuitBreakerAction> {
    Some(CircuitBreakerAction::RepeatedBatchSequence {
        count,
        tool_name: WAIT_BATCH_TOOL.to_string(),
        args: WAIT_BATCH_ARGS.to_string(),
    })
}

fn batch_escalate(count: usize) -> Option<CircuitBreakerAction> {
    Some(CircuitBreakerAction::RepeatedBatchSequenceEscalate {
        count,
        tool_name: WAIT_BATCH_TOOL.to_string(),
        args: WAIT_BATCH_ARGS.to_string(),
    })
}

fn batch_hard_break(count: usize) -> Option<CircuitBreakerAction> {
    Some(CircuitBreakerAction::HardBreak {
        count,
        tool_name: WAIT_BATCH_TOOL.to_string(),
        args: WAIT_BATCH_ARGS.to_string(),
    })
}

#[test]
fn pure_fast_batches_keep_configured_hard_break_above_wait_cap() {
    // G4.1: threshold 20 + offset 20 configures the batch hard break at 40;
    // the overall cap (guide 10 + break 10) must not cut it to 21.
    let wait = WaitPreventionSettings::default();
    assert_eq!(fast_batch_action(20, 20, 20, &wait), batch_sequence(21));
    assert_eq!(fast_batch_action(38, 20, 20, &wait), batch_escalate(39));
    assert_eq!(fast_batch_action(39, 20, 20, &wait), batch_hard_break(40));
}

#[test]
fn pure_fast_batches_ignore_small_wait_counts() {
    // G4.1: guide 1 + break 1 must not change fast batch behavior.
    let wait = WaitPreventionSettings {
        guide_count: 1,
        break_count: 1,
        ..WaitPreventionSettings::default()
    };
    assert_eq!(fast_batch_action(2, 3, 2, &wait), batch_sequence(3));
    assert_eq!(fast_batch_action(3, 3, 2, &wait), batch_escalate(4));
    assert_eq!(fast_batch_action(4, 3, 2, &wait), batch_hard_break(5));
}

#[test]
fn nine_slow_one_fast_identical_batches_are_bounded_by_overall_cap() {
    // G3.1: a 9-slow/1-fast batch cycle restarts the wait ladder every 10
    // batches while the newest batch is fast.
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &duration_mix_batch_history(10, |i| i % 10 != 9),
            &current_wait_batch("11"),
            3,
            2,
            &WaitPreventionSettings::default(),
        ),
        None,
        "the 11th identical batch stays below the overall cap"
    );
    assert_eq!(
        evaluate_batch_circuit_breaker(
            &duration_mix_batch_history(20, |i| i % 10 != 9),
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
        "the 21st identical batch must hard-break even with a repeating duration mix"
    );
}

#[tokio::test]
async fn preprocess_changing_slow_batch_still_blocks_its_fast_member() {
    // G3.2: the slow member's result progresses every turn, so the batch never
    // repeats an identical outcome (previous = 1) and never forms a wait streak.
    // The batch ladder must therefore NOT own the members: the byte-identical
    // `readFile` error in the same batch has to reach its own per-tool soft
    // ladder at count 3. Before the fix the gate treated any single slow batch
    // as a wait streak and skipped the per-tool scan, which looped forever.
    let session_id = "changing-slow-batch-session";
    let active_sessions = ensure_active_sessions();
    let mut history: Vec<Message> = Vec::new();
    let wait_args = r#"{"processId":"proc-1","timeout":10}"#;
    let read_args = r#"{"path":"src/main.ts"}"#;

    for turn in 0..3 {
        {
            let mut sessions = active_sessions.write().await;
            sessions.insert(
                session_id.to_string(),
                build_active_session(session_id, history.clone()),
            );
        }

        let wait_id = format!("tc-{turn}a");
        let read_id = format!("tc-{turn}b");
        let current = vec![
            test_tool_call(&wait_id, "workspace__waitForProcess", wait_args),
            test_tool_call(&read_id, "workspace__readFile", read_args),
        ];
        let mut assistant_message = test_message(
            &format!("assistant-{turn}"),
            "assistant",
            Some(current),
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

        assert!(
            preprocess_result.forced_stop.is_none(),
            "turn {}: a changing slow batch must never hard-break",
            turn + 1
        );

        if turn < 2 {
            assert!(
                preprocess_result.loop_prevention_short_circuits.is_empty(),
                "turn {}: identical readFile errors must stay below the soft threshold",
                turn + 1
            );
        } else {
            assert_eq!(
                preprocess_result.loop_prevention_short_circuits.len(),
                1,
                "only the repeatedly failing fast member is short-circuited"
            );
            assert!(
                !preprocess_result
                    .loop_prevention_short_circuits
                    .contains_key(&wait_id),
                "the slow member whose result progresses must keep running"
            );
            let short_circuit = preprocess_result
                .loop_prevention_short_circuits
                .get(&read_id)
                .expect("the 3rd identical readFile error is soft-blocked");
            assert_eq!(short_circuit.kind, LoopPreventionKind::RepeatedErrorOutcome);
            assert_eq!(short_circuit.count, 3);
        }

        history.push(assistant_message);
        history.push(test_message(
            &format!("tool-{turn}a"),
            "tool",
            None,
            Some(&wait_id),
            Some(serde_json::json!({ "executionDurationMs": 12_000 })),
            &format!("Process proc-1: running ({}s elapsed)", turn),
            Some(false),
        ));
        history.push(test_message(
            &format!("tool-{turn}b"),
            "tool",
            None,
            Some(&read_id),
            None,
            "Error: file not found",
            Some(true),
        ));
    }
}

#[tokio::test]
async fn preprocess_fast_tail_wait_batch_does_not_inherit_owned_turns() {
    // G3.3: 8 identical slow wait batches (all owned by the batch ladder, and
    // guided once past the guide count) followed by 1 identical FAST batch.
    // The newest batch being fast puts the batch wait ladder out of play
    // (slow_suffix = 0), so the per-tool scan runs again — it must not inherit
    // the owned batches as fast attempts for the fast member. Before the fix
    // the fast member saw 9 fast attempts and hard-broke with no warning; now
    // every owned turn is skipped and nothing fires.
    let session_id = "fast-tail-wait-batch-session";
    let active_sessions = ensure_active_sessions();
    let history = duration_mix_batch_history(9, |i| i < 8);
    {
        let mut sessions = active_sessions.write().await;
        sessions.insert(
            session_id.to_string(),
            build_active_session(session_id, history),
        );
    }

    let current = current_wait_batch("-tail");
    let mut assistant_message = test_message(
        "assistant-tail",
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

    assert!(
        preprocess_result.forced_stop.is_none(),
        "owned wait batches must not be re-counted as per-tool fast attempts"
    );
    assert!(
        !preprocess_result
            .loop_prevention_short_circuits
            .contains_key(&current[0].id),
        "the slow member keeps its own wait ladder (count 3, below the guide count)"
    );
    let short_circuit = preprocess_result
        .loop_prevention_short_circuits
        .get(&current[1].id)
        .expect("the fast member is soft-blocked, not hard-broken");
    assert_eq!(
        short_circuit.kind,
        LoopPreventionKind::RepeatedSuccessOutcome
    );
    assert_eq!(
        short_circuit.count, 3,
        "only the unowned batches 1 and 0 plus the current one count as fast attempts"
    );
}
