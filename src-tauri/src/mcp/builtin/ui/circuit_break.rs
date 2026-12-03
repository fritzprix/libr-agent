use std::sync::{Arc, Mutex};

use handlebars::Handlebars;
use serde_json::{json, Value};

use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::types::{MCPContent, MCPResult};

use super::non_empty_string_arg;

pub(super) const CIRCUIT_BREAK_TEMPLATE: &str = include_str!("templates/circuit-break.hbs");

/// The `kind` argument value of `ui__circuitBreak` / `ui__resumeCircuitBreak`
/// for a break caused by invalid tool-call arguments (#2957). One shared
/// constant: the invalid-args guard writes it, the resume selection compares
/// it, and the tests assert it — a typo on either side is now a compile
/// error instead of silently wrong guidance.
pub const CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS: &str = "invalidToolArgs";

pub(super) fn circuit_break(
    handlebars: &Arc<Mutex<Handlebars<'static>>>,
    args: Value,
) -> Result<MCPResult, String> {
    let tool_name = match args.get("toolName").and_then(|v| v.as_str()) {
        Some(v) => v,
        None => return Ok(missing_param_error("toolName", ToolGroup::UI)),
    };
    let repetition_count = args
        .get("repetitionCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let args_str = args.get("args").and_then(|v| v.as_str()).unwrap_or("");
    // Callers other than the identical-call loop guard (for example, the
    // invalid tool-call arguments guard) give their own reason. When set,
    // the card shows it instead of the identical-parameters wording.
    let reason = non_empty_string_arg(&args, "reason");

    // Handlebars {{toolName}}/{{args}} HTML-escape once. Triple-stash {{{contextJson}}}
    // is raw — neutralize </script> breakouts from LLM-controlled strings.
    // `kind` (#2957) travels through the card to the Resume call so the
    // resume guidance can match the cause (`invalidToolArgs` vs loop).
    let kind = non_empty_string_arg(&args, "kind");
    let context_json = json!({
        "toolName": tool_name,
        "repetitionCount": repetition_count,
        "args": args_str,
        "kind": kind.unwrap_or(""),
    });
    let context_json_for_script = context_json
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");

    let data = json!({
        "toolName": tool_name,
        "repetitionCount": repetition_count,
        "args": args_str,
        "reason": reason.unwrap_or(""),
        "kind": kind.unwrap_or(""),
        "contextJson": context_json_for_script,
    });

    let handlebars = handlebars.lock().unwrap();
    let html = match handlebars.render("circuit-break", &data) {
        Ok(h) => h,
        Err(e) => {
            return Ok(guided_error(
                ErrorCategory::OperationFailed,
                format!("Failed to render circuit breaker: {}", e),
                ToolGroup::UI,
            )
            .with_guidance(vec![
                "Verify internal tool name and arguments are valid".to_string()
            ])
            .to_mcp_result());
        }
    };

    let warning_message = match reason {
        Some(reason) => format!("⚠️ Circuit Breaker Triggered\n\n{}", reason),
        None => format!(
            "⚠️ Circuit Breaker Triggered\n\nThe tool \"{}\" has been called {} times consecutively with identical parameters.\n\nThis usually indicates the agent is stuck in a loop. Please review the situation and click Resume to continue.",
            tool_name, repetition_count
        ),
    };

    Ok(crate::mcp::builtin::utils::create_resource_response(
        &format!("ui://circuit-break/{}", uuid::Uuid::new_v4()),
        "text/html",
        &html,
        "ui",
        "circuitBreak",
        Some(&warning_message),
    ))
}

pub(super) fn resume_circuit_break(args: Value) -> Result<MCPResult, String> {
    let tool_name = args
        .get("toolName")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let repetition_count = args
        .get("repetitionCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    // #2957: the break card passes its cause kind through. An
    // invalid-arguments break never ran the tool, so the resume text
    // must guide toward smaller output, not "different approach".
    let kind = args.get("kind").and_then(|v| v.as_str()).unwrap_or("");

    let text = if kind == CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS {
        format!(
            "🔄 Execution Resumed by User\n\n⚠️ IMPORTANT: Your previous tool-call arguments for \"{}\" were cut off or not valid JSON, so the tool did NOT run (it was attempted {} time(s)).\n\nThe arguments may have been too large for one tool call. Please:\n1. Split the output into smaller parts — for example, write a large file in several smaller calls instead of one\n2. Keep each tool call's arguments short\n3. Do NOT send the same large payload again",
            tool_name, repetition_count
        )
    } else {
        format!(
            "🔄 Execution Resumed by User\n\n⚠️ IMPORTANT: You have called \"{}\" {} times with the same parameters.\n\nThis suggests your current approach is not working. Please:\n1. Analyze why the previous attempts failed (use planning__reflect if you need a structured critique → reflection → nextAction)\n2. Try a DIFFERENT approach or tool\n3. If the error persists, inform the user about the limitation\n\nDo NOT repeat the same tool call again.",
            tool_name, repetition_count
        )
    };

    Ok(MCPResult {
        content: Some(vec![MCPContent::Text { text }]),
        structured_content: None,
        is_error: Some(false),
    })
}

#[cfg(test)]
mod tests {
    use super::super::UiServer;
    use super::CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS;
    use crate::mcp::types::{MCPContent, MCPResult};
    use serde_json::json;

    fn first_text(result: MCPResult) -> String {
        result
            .content
            .expect("content")
            .into_iter()
            .find_map(|item| match item {
                MCPContent::Text { text } => Some(text),
                _ => None,
            })
            .expect("warning text content")
    }

    fn embedded_html(result: MCPResult) -> String {
        result
            .content
            .expect("content")
            .into_iter()
            .find_map(|item| match item {
                MCPContent::Resource { resource, .. } => resource
                    .get("text")
                    .and_then(|v| v.as_str())
                    .map(str::to_string),
                _ => None,
            })
            .expect("embedded HTML resource")
    }

    #[test]
    fn circuit_break_card_shows_reason_instead_of_loop_text() {
        // The chat UI renders the HTML card, so the reason must be in the
        // card, not only in the tool result text (#2955).
        let html = embedded_html(
            UiServer::new()
                .circuit_break(json!({
                    "toolName": "workspace__writeFile",
                    "repetitionCount": 4,
                    "args": "{\"path\": \"a",
                    "reason": "The model sent invalid arguments for the tool \"workspace__writeFile\" in 4 replies in a row (truncated_tool_args_string).",
                }))
                .expect("resource response"),
        );
        assert!(html.contains("invalid arguments for the tool"));
        assert!(html.contains("truncated_tool_args_string"));
        assert!(!html.contains("identical\n        parameters"));
        assert!(!html.contains("stuck in a loop"));
    }

    #[test]
    fn circuit_break_card_keeps_loop_text_without_reason() {
        for args in [
            json!({ "toolName": "workspace__writeFile", "repetitionCount": 5, "args": "{}" }),
            json!({
                "toolName": "workspace__writeFile",
                "repetitionCount": 5,
                "args": "{}",
                "reason": "   ",
            }),
        ] {
            let html = embedded_html(
                UiServer::new()
                    .circuit_break(args)
                    .expect("resource response"),
            );
            assert!(html.contains("identical\n        parameters"));
            assert!(html.contains("stuck in a loop"));
        }
    }

    #[test]
    fn circuit_break_card_html_escapes_reason() {
        // reason is LLM/caller-controlled; the card must not render it raw.
        let html = embedded_html(
            UiServer::new()
                .circuit_break(json!({
                    "toolName": "x__y",
                    "repetitionCount": 4,
                    "args": "{}",
                    "reason": "bad <script>alert(1)</script> args",
                }))
                .expect("resource response"),
        );
        assert!(html.contains("&lt;script&gt;"));
        assert!(!html.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn circuit_break_uses_caller_reason_when_provided() {
        // Callers other than the identical-call loop guard (for example, the
        // invalid tool-call arguments guard) pass their own reason.
        let text = first_text(
            UiServer::new()
                .circuit_break(json!({
                    "toolName": "workspace__writeFile",
                    "repetitionCount": 4,
                    "args": "{}",
                    "reason": "The model sent invalid arguments for the tool \"x\".",
                }))
                .expect("resource response"),
        );
        assert!(text.starts_with("⚠️ Circuit Breaker Triggered"));
        assert!(text.contains("The model sent invalid arguments for the tool \"x\"."));
        assert!(!text.contains("identical parameters"));
    }

    #[test]
    fn circuit_break_falls_back_to_identical_call_text() {
        // Missing or blank reason keeps the loop-guard wording.
        for args in [
            json!({ "toolName": "workspace__writeFile", "repetitionCount": 5, "args": "{}" }),
            json!({
                "toolName": "workspace__writeFile",
                "repetitionCount": 5,
                "args": "{}",
                "reason": "   ",
            }),
        ] {
            let text = first_text(
                UiServer::new()
                    .circuit_break(args)
                    .expect("resource response"),
            );
            assert!(text.starts_with("⚠️ Circuit Breaker Triggered"));
            assert!(
                text.contains("has been called 5 times consecutively with identical parameters")
            );
        }
    }

    // --- #2957: the Resume guidance must match the break cause -------------

    #[test]
    fn resume_after_invalid_args_break_gives_split_output_guidance() {
        let text = first_text(
            UiServer::new()
                .resume_circuit_break(json!({
                    "toolName": "workspace__writeFile",
                    "repetitionCount": 4,
                    "kind": CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS,
                }))
                .expect("resume result"),
        );
        assert!(text.starts_with("🔄 Execution Resumed by User"));
        assert!(
            text.contains("cut off or not valid JSON"),
            "resume text names the actual cause: {text}"
        );
        assert!(text.contains("did NOT run"), "the tool never ran: {text}");
        assert!(
            text.contains("smaller parts"),
            "resume text tells the model to split the output: {text}"
        );
        assert!(
            !text.contains("same parameters"),
            "the identical-loop wording must not appear: {text}"
        );
        assert!(
            !text.contains("DIFFERENT approach"),
            "\"try a different tool\" is wrong guidance here: {text}"
        );
    }

    #[test]
    fn resume_after_identical_call_loop_keeps_loop_text() {
        let text = first_text(
            UiServer::new()
                .resume_circuit_break(json!({
                    "toolName": "workspace__runShell",
                    "repetitionCount": 5,
                }))
                .expect("resume result"),
        );
        assert!(text.contains("times with the same parameters"));
        assert!(text.contains("DIFFERENT approach"));
        assert!(
            !text.contains("cut off or not valid JSON"),
            "the invalid-args wording must not appear: {text}"
        );
    }

    #[test]
    fn resume_with_missing_or_unknown_kind_falls_back_to_loop_text() {
        for args in [
            json!({ "toolName": "workspace__runShell", "repetitionCount": 5 }),
            json!({ "toolName": "workspace__runShell", "repetitionCount": 5, "kind": "" }),
            json!({ "toolName": "workspace__runShell", "repetitionCount": 5, "kind": "   " }),
            json!({ "toolName": "workspace__runShell", "repetitionCount": 5, "kind": "somethingElse" }),
        ] {
            let text = first_text(
                UiServer::new()
                    .resume_circuit_break(args)
                    .expect("resume result"),
            );
            assert!(
                text.contains("times with the same parameters"),
                "unknown kind falls back to the loop text: {text}"
            );
        }
    }

    #[test]
    fn circuit_break_card_carries_kind_into_the_resume_context() {
        // The card's resume button sends `kind` from the context JSON
        // (#2957), so the rendered script must contain the actual value.
        let html = embedded_html(
            UiServer::new()
                .circuit_break(json!({
                    "toolName": "workspace__writeFile",
                    "repetitionCount": 4,
                    "args": "{}",
                    "kind": CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS,
                }))
                .expect("resource response"),
        );
        assert!(html.contains(CIRCUIT_BREAK_KIND_INVALID_TOOL_ARGS));
        // S1.2: without a kind the context JSON itself must render
        // `"kind":""` — the button then sends an empty kind, and the
        // resume tool falls back to the loop text.
        let html = embedded_html(
            UiServer::new()
                .circuit_break(json!({
                    "toolName": "workspace__writeFile",
                    "repetitionCount": 5,
                    "args": "{}",
                }))
                .expect("resource response"),
        );
        assert!(
            html.contains(r#""kind":"""#),
            "context JSON must carry an empty kind: {}",
            html.lines()
                .find(|line| line.contains("contextData"))
                .unwrap_or("<contextData line not found>")
        );
    }
}
