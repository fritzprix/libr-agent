use crate::mcp::builtin::error_guidance::SuccessHint;
use crate::mcp::types::MCPResult;
use serde_json::Value;

pub(super) enum DomActionOutcome {
    Success,
    NotFound,
    NotVisible,
    Other(String),
}

/// Require an exact success/error token so `"null"` and echoed phrases are not false successes.
pub(super) fn classify_dom_action_result(result: &str, success_token: &str) -> DomActionOutcome {
    let token = result.trim().trim_matches('"');
    if token == success_token {
        return DomActionOutcome::Success;
    }
    if token == "Element not found" {
        return DomActionOutcome::NotFound;
    }
    if token == "Element not visible" {
        return DomActionOutcome::NotVisible;
    }
    DomActionOutcome::Other(if token.is_empty() {
        "(empty)".to_string()
    } else {
        token.to_string()
    })
}

/// Format interactive elements list to match TypeScript output format
pub(super) fn format_interactive_elements(
    json_result: &str,
    filter_type: &str,
    scope: &str,
) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Element {
        index: usize,
        tag: String,
        text: String,
        attributes: serde_json::Map<String, Value>,
        selector: String,
    }

    let trimmed = json_result.trim();
    // userChrome evaluate often returns literal "null" under CSP; treat as empty, not a hard parse error.
    if trimmed.is_empty() || trimmed == "null" || trimmed == "undefined" {
        return Ok(
            "Interactable discovery unavailable: page CSP likely blocked evaluate on userChrome \
(or the script returned no data). Use known selectors with browser__clickElement / \
browser__inputText, or create a session with browser=\"sidecar\"."
                .to_string(),
        );
    }

    let elements: Vec<Element> = serde_json::from_str(trimmed)
        .map_err(|e| format!("Failed to parse elements JSON: {}", e))?;

    if elements.is_empty() {
        let filter_label = filter_type.replace('_', " ");
        let scope_label = if scope == "viewport" {
            "current viewport"
        } else {
            "page"
        };
        return Ok(format!(
            "No {} elements found in {}.",
            filter_label, scope_label
        ));
    }

    // Header with metadata
    let filter_label = filter_type.replace('_', " ");
    let scope_label = if scope == "viewport" {
        "viewport"
    } else {
        "page"
    };
    let mut output = format!(
        "Found {} {} element(s) in {}:\n\n",
        elements.len(),
        filter_label,
        scope_label
    );

    // Format each element
    for el in &elements {
        // Format attributes
        let attrs: Vec<String> = el
            .attributes
            .iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| {
                if let Some(s) = v.as_str() {
                    format!("{}=\"{}\"", k, s)
                } else {
                    String::new()
                }
            })
            .filter(|s| !s.is_empty())
            .collect();

        let attr_str = if !attrs.is_empty() {
            format!(" {}", attrs.join(" "))
        } else {
            String::new()
        };

        let text_str = if !el.text.is_empty() {
            format!(" \"{}\"", el.text)
        } else {
            String::new()
        };

        output.push_str(&format!(
            "[{}] <{}{}>{}\n",
            el.index, el.tag, attr_str, text_str
        ));
        output.push_str(&format!("    Selector: {}\n\n", el.selector));
    }

    // Footer with usage hint
    output.push_str("💡 Tip: Selectors can be used to interact with these elements.");

    Ok(output)
}

/// Post-action rich response: captures page title + URL to confirm result
pub async fn create_rich_response(
    service: &crate::services::InteractiveBrowserServer,
    session_id: &str,
    action_result: &str,
) -> Result<MCPResult, String> {
    // Prefer tabs/CDP page state — userChrome `evaluate` is unreliable under strict page CSP.
    let (title, url) = match service.get_page_state(session_id).await {
        Ok(state) => (
            state
                .title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| "Unknown Title".to_string()),
            if state.url.trim().is_empty() {
                "Unknown URL".to_string()
            } else {
                state.url
            },
        ),
        Err(_) => ("Unknown Title".to_string(), "Unknown URL".to_string()),
    };
    let summary = format!(
        "Status: Success\nAction: {}\n\n--- Page State ---\nTitle: {}\nURL: {}\n",
        action_result, title, url
    );
    let hint = SuccessHint::new(
        summary,
        vec![
            "Use `browser__getPageContent({})` to read the full page content.".to_string(),
            "Use `browser__clickElement` to interact with elements.".to_string(),
            "Use `inputText` to type into forms.".to_string(),
        ],
    );
    Ok(hint.to_mcp_result())
}
