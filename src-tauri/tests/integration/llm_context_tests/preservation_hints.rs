// Compaction preservation hints and artifact sanitization tests split out of the single-file module (#3438).
use super::*;

#[test]
fn test_build_compaction_preservation_hints_capture_active_request_and_references() {
    let mut read_file = make_message("m0", "assistant", "Reading types file");
    read_file.tool_calls = Some(vec![AgentToolCall {
        id: "call_A".to_string(),
        r#type: "function".to_string(),
        function: ToolCallFunction {
            name: "read_file".to_string(),
            arguments: json!({
                "path": "src/lib/types.ts"
            })
            .to_string(),
        },
    }]);

    let mut tool_result = make_message(
        "m1",
        "tool",
        "interface InterfaceA { id: string }\ninterface InterfaceB { name: string }",
    );
    tool_result.tool_call_id = Some("call_A".to_string());

    let request = make_message(
        "m2",
        "user",
        "Rename `InterfaceB` to `InterfaceC` after the `read_file` result.",
    );

    let hints = build_compaction_preservation_hints(&[read_file, tool_result, request]);
    assert_eq!(hints.active_request.len(), 1);
    assert!(hints.active_request[0].contains("InterfaceB"));
    assert!(hints.active_request[0].contains("InterfaceC"));
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("src/lib/types.ts")),
        "required references should keep the referenced file path"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("InterfaceB")),
        "required references should keep the referenced existing symbol"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("InterfaceC")),
        "required references should keep the requested target symbol"
    );
}

#[test]
fn test_build_compaction_preservation_hints_capture_consecutive_external_request_block() {
    let mut first_request = make_message("m0", "user", "Refactor the compaction contract.");
    first_request.source = Some(MessageSource::Ui);
    let mut second_request = make_message(
        "m1",
        "user",
        "Specifically update `docs/specs/message-compaction.md` and keep `Active Request` semantic.",
    );
    second_request.source = Some(MessageSource::Ui);

    let hints = build_compaction_preservation_hints(&[first_request, second_request]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("Refactor the compaction contract")),
        "the first message in a contiguous external request block should remain in the distillation seed"
    );
    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("Active Request")),
        "the latest message in the contiguous external request block should also remain in the distillation seed"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("docs/specs/message-compaction.md")),
        "required references should still be extracted from the contiguous request block"
    );
}

#[test]
fn test_build_compaction_preservation_hints_ignore_synthetic_user_messages() {
    let mut synthetic = make_message("compaction-instruction-legacy", "user", "Synthetic message");
    synthetic.source = Some(MessageSource::CompactionInstruction);

    let hints = build_compaction_preservation_hints(&[synthetic]);
    assert!(hints.active_request.is_empty());
    assert!(hints.required_references.is_empty());
}

#[test]
fn test_build_compaction_preservation_hints_carry_forward_prior_summary_open_requests() {
    let prior_summary = "\
### Stable Context
- Existing work item

### Key Decisions & Constraints
- Keep refactor incremental

### Active Request
- Refactor `src/lib/file-b.ts`

### Required References
- Preserve file path `src/lib/file-b.ts`
- Preserve identifier `InterfaceB`

### Current State
- Refactor still pending

### Recent Tool Results
- read_file(path=src/lib/file-b.ts) -> success

### Next Actions
- Update references";
    let summary_message = make_compact_summary_message(
        "m0",
        "assistant",
        &build_compact_summary_text(prior_summary, &[]),
    );
    let request = make_message("m1", "user", "Also update `src/lib/file-c.ts`.");

    let hints = build_compaction_preservation_hints(&[summary_message, request]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("src/lib/file-b.ts")),
        "prior unresolved request should be carried forward from the previous summary"
    );
    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("src/lib/file-c.ts")),
        "new request should still be included"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("InterfaceB")),
        "prior required references should be carried forward from the previous summary"
    );
}

#[test]
fn test_build_compaction_preservation_hints_prioritize_live_external_request_over_full_summary_limit(
) {
    let prior_summary = "\
### Stable Context
- Existing work item

### Active Request
- Preserve `src/lib/file-a.ts`
- Preserve `src/lib/file-b.ts`
- Preserve `src/lib/file-c.ts`
- Preserve `src/lib/file-d.ts`

### Required References
- Preserve file path `src/lib/file-a.ts`

### Current State
- Refactor still pending";
    let summary_message = make_compact_summary_message(
        "m0",
        "assistant",
        &build_compact_summary_text(prior_summary, &[]),
    );
    let request = make_message(
        "m1",
        "user",
        "Also update `src/lib/live-file.ts` immediately.",
    );

    let hints = build_compaction_preservation_hints(&[summary_message, request]);

    assert_eq!(
        hints.active_request.len(),
        4,
        "active request hints should still obey the fixed bullet budget"
    );
    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("src/lib/live-file.ts")),
        "the latest live external request must survive even when prior summary active-request bullets already fill the limit"
    );
}

#[test]
fn test_build_compaction_preservation_hints_preserves_colon_terminated_request_bullets() {
    let prior_summary = "\
### Stable Context
- Existing work item

### Active Request
- Next step:
- Refactor `src/lib/file-b.ts`

### Required References
- Preserve file path `src/lib/file-b.ts`
";
    let summary_message = make_compact_summary_message(
        "m0",
        "assistant",
        &build_compact_summary_text(prior_summary, &[]),
    );

    let hints = build_compaction_preservation_hints(&[summary_message]);

    assert!(
        hints.active_request.iter().any(|hint| hint == "Next step:"),
        "colon-terminated request bullets should remain part of the active request"
    );
}

#[test]
fn test_build_compaction_preservation_hints_accept_plain_section_headings() {
    let prior_summary = "\
Stable Context:
- Existing work item

Active Request:
- Refactor `src/lib/file-b.ts`

Required References:
- Preserve file path `src/lib/file-b.ts`
";
    let summary_message = make_compact_summary_message(
        "m0",
        "assistant",
        &build_compact_summary_text(prior_summary, &[]),
    );

    let hints = build_compaction_preservation_hints(&[summary_message]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("src/lib/file-b.ts")),
        "plain section headings should still feed Active Request hints"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("src/lib/file-b.ts")),
        "plain section headings should still feed Required References hints"
    );
    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("src/lib/file-b.ts")),
        "subsequent bullets in the same section should still be collected"
    );
}

#[test]
fn test_build_compaction_preservation_hints_filter_non_identifier_backticks_and_non_paths() {
    let request = make_message(
        "m0",
        "user",
        "Run `pnpm refactor:validate`, keep version 18.3 noted, and rename `ActualSymbol` in `src/lib/types.ts`.",
    );

    let hints = build_compaction_preservation_hints(&[request]);

    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("ActualSymbol")),
        "real identifier references should be preserved"
    );
    assert!(
        hints
            .required_references
            .iter()
            .any(|hint| hint.contains("src/lib/types.ts")),
        "real file paths should be preserved"
    );
    assert!(
        !hints
            .required_references
            .iter()
            .any(|hint| hint.contains("pnpm refactor:validate")),
        "command-like backtick spans should not consume required reference slots"
    );
    assert!(
        !hints
            .required_references
            .iter()
            .any(|hint| hint.contains("18.3")),
        "bare dotted values should not be treated as file paths"
    );
}

#[test]
fn test_build_compaction_preservation_hints_strip_harness_meta_wrappers() {
    let request = make_message(
        "m0",
        "user",
        "<current_datetime>2026-05-26T19:38:10.415+09:00</current_datetime>\n\nFix spawnPickups in `doom-app/src/game.cpp`.\n\n<system_reminder>\nConsider updating plan.md to reflect current progress and next steps.\n</system_reminder>\n<system_reminder>\n<sql_tables>Available tables: todos, todo_deps, inbox_entries</sql_tables>\n</system_reminder>",
    );

    let hints = build_compaction_preservation_hints(&[request]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("Fix spawnPickups in `doom-app/src/game.cpp`.")),
        "semantic user request should survive wrapper stripping"
    );
    assert!(
        !hints
            .active_request
            .iter()
            .any(|hint| hint.contains("current_datetime") || hint.contains("system_reminder")),
        "harness metadata wrappers must not leak into active request hints"
    );
}

#[test]
fn test_sanitize_compaction_semantic_text_strips_multiline_wrapper_blocks() {
    let sanitized = sanitize_compaction_semantic_text(
        "Keep this request.\n<current_datetime>\n2026-05-26T20:05:13.256+09:00\n</current_datetime>\n<system_reminder>\n<sql_tables>Available tables: todos, todo_deps, inbox_entries</sql_tables>\n</system_reminder>\nStill keep this.",
    );

    assert_eq!(sanitized, "Keep this request.\nStill keep this.");
}

#[test]
fn test_compaction_artifact_line_detects_known_divider_and_wrapper_lines() {
    assert!(is_compaction_artifact_line(
        "Latest included: doom-app/src/game.cpp"
    ));
    assert!(is_compaction_artifact_line("345 messages condensed"));
    assert!(is_compaction_artifact_line("<system_reminder>"));
    assert!(is_compaction_artifact_line("</system_reminder>"));
    assert!(!is_compaction_artifact_line(
        "Fix spawnPickups in doom-app/src/game.cpp"
    ));
}

#[test]
fn test_build_compaction_preservation_hints_strip_compact_divider_chrome_from_fenced_text() {
    let request = make_message(
        "m0",
        "user",
        "```컨텍스트가 위에서 압축됨\nEarlier: Earlier conversation context\nLatest included: doom-app/src/game.cpp\n345 messages condensed\nSummary\nFix spawnPickups stale end anchor in `doom-app/src/game.cpp`.\n```",
    );

    let hints = build_compaction_preservation_hints(&[request]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("Fix spawnPickups stale end anchor")),
        "semantic request text should remain after compact divider chrome is removed"
    );
    assert!(
        !hints.active_request.iter().any(|hint| {
            hint.contains("컨텍스트가 위에서 압축됨")
                || hint.contains("Earlier:")
                || hint.contains("Latest included:")
                || hint.contains("messages condensed")
        }),
        "compact divider chrome must not leak into active request hints"
    );
}

#[test]
fn test_build_compaction_preservation_hints_strip_multiline_harness_wrappers() {
    let request = make_message(
        "m0",
        "user",
        "Fix spawnPickups in `doom-app/src/game.cpp`.\n<current_datetime>\n2026-05-26T20:06:01.072+09:00\n</current_datetime>\n<system_reminder>\n<sql_tables>Available tables: todos, todo_deps, inbox_entries</sql_tables>\n</system_reminder>",
    );

    let hints = build_compaction_preservation_hints(&[request]);

    assert!(
        hints
            .active_request
            .iter()
            .any(|hint| hint.contains("Fix spawnPickups in `doom-app/src/game.cpp`.")),
        "semantic request should survive multiline wrapper stripping"
    );
    assert!(
        !hints.active_request.iter().any(|hint| {
            hint.contains("current_datetime")
                || hint.contains("system_reminder")
                || hint.contains("sql_tables")
                || hint.contains("2026-05-26")
        }),
        "multiline harness wrapper content must not leak into active request hints"
    );
}
