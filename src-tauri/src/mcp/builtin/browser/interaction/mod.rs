mod format;
mod scripts;

pub use format::create_rich_response;

use crate::mcp::builtin::browser::BrowserServer;
use crate::mcp::builtin::error_guidance::{
    guided_error, invalid_input_error, missing_param_error, operation_failed_error, ErrorCategory,
    SuccessHint, ToolGroup,
};
use crate::mcp::types::MCPResult;
use format::{classify_dom_action_result, format_interactive_elements, DomActionOutcome};
use scripts::{get_filter_script, suggest_selectors};
use serde_json::Value;

fn require_browser_session_id(
    server: &BrowserServer,
    action_label: &str,
) -> Result<Result<String, MCPResult>, String> {
    let browser_session_id = {
        let guard = server
            .browser_session_id
            .read()
            .map_err(|e| e.to_string())?;
        guard.clone()
    };

    match browser_session_id {
        Some(id) => Ok(Ok(id)),
        None => Ok(Err(guided_error(
            ErrorCategory::ResourceNotFound,
            "No active browser session found for this agent",
            ToolGroup::Browser,
        )
        .guidance(vec![
            "Use browser__createSession FIRST to start a browser session".to_string(),
            format!(
                "Wait for browser__createSession to return a success message before {}",
                action_label
            ),
        ])
        .to_mcp_result())),
    }
}

pub async fn click_element(server: &BrowserServer, args: Value) -> Result<MCPResult, String> {
    let service = server.get_browser_service()?;
    let browser_session_id = match require_browser_session_id(server, "clicking elements")? {
        Ok(id) => id,
        Err(err_result) => return Ok(err_result),
    };

    let selector = match args.get("selector").and_then(|v| v.as_str()) {
        Some(s) => s,
        Option::None => return Ok(missing_param_error("selector", ToolGroup::Browser)),
    };

    // Proactive CSS selector validation
    if selector.trim().is_empty() {
        return Ok(invalid_input_error(
            "CSS selector cannot be empty",
            ToolGroup::Browser,
        ));
    }

    match service
        .click_element(&browser_session_id, selector)
        .await
    {
        Ok(res) => match classify_dom_action_result(&res, "Clicked element") {
            DomActionOutcome::Success => {
                create_rich_response(&service, &browser_session_id, "Clicked element").await
            }
            DomActionOutcome::NotFound => {
                let suggestions = suggest_selectors(&service, &browser_session_id).await;
                Ok(operation_failed_error(
                    "Click element",
                    &format!("Element with selector '{}' not found{}", selector, suggestions),
                    vec![
                        "Verify the selector is correct CSS syntax".to_string(),
                        "The element might be lazy-loaded. Use `scrollPage` to load more content down the page.".to_string(),
                        "Use browser__listInteractable to find valid selectors".to_string(),
                    ],
                    ToolGroup::Browser,
                ))
            }
            DomActionOutcome::NotVisible => Ok(operation_failed_error(
                "Click element",
                &format!("Element with selector '{}' is not visible", selector),
                vec![
                    "The element exists but is hidden. Use `browser__getPageContent({})` to analyze the page structure and find a parent container or toggle button.".to_string(),
                    "The element might be lazy-loaded or off-screen. Use `scrollPage` to potentially trigger its visibility.".to_string(),
                    "Use `browser__listInteractable` to find visible elements that might reveal this target.".to_string(),
                ],
                ToolGroup::Browser,
            )),
            DomActionOutcome::Other(message) => Ok(operation_failed_error(
                "Click element",
                &format!(
                    "Unexpected click result for selector '{}': {}",
                    selector, message
                ),
                vec![
                    "Verify the selector is correct CSS syntax".to_string(),
                    "Use browser__listInteractable to find valid selectors".to_string(),
                    "On userChrome, reload the Chrome extension after updating LibrAgent".to_string(),
                ],
                ToolGroup::Browser,
            )),
        },
        Err(e) => Ok(operation_failed_error(
            "Click element",
            &e,
            vec![
                "Verify the selector is correct CSS syntax".to_string(),
                "Try using `scrollPage` to reveal lazy-loaded elements".to_string(),
                "Use browser__listInteractable to find valid selectors".to_string(),
                "On userChrome, reload the Chrome extension after updating LibrAgent (Unsupported method: clickElement means a stale service worker)".to_string(),
            ],
            ToolGroup::Browser,
        )),
    }
}

pub async fn input_text(server: &BrowserServer, args: Value) -> Result<MCPResult, String> {
    let service = server.get_browser_service()?;
    let browser_session_id = match require_browser_session_id(server, "inputting text")? {
        Ok(id) => id,
        Err(err_result) => return Ok(err_result),
    };

    let selector = match args.get("selector").and_then(|v| v.as_str()) {
        Some(s) => s,
        Option::None => return Ok(missing_param_error("selector", ToolGroup::Browser)),
    };
    let text = match args.get("text").and_then(|v| v.as_str()) {
        Some(t) => t,
        Option::None => return Ok(missing_param_error("text", ToolGroup::Browser)),
    };

    // Proactive CSS selector validation
    if selector.trim().is_empty() {
        return Ok(invalid_input_error(
            "CSS selector cannot be empty",
            ToolGroup::Browser,
        ));
    }

    match service
        .input_text(&browser_session_id, selector, text)
        .await
    {
        Ok(res) => match classify_dom_action_result(&res, "Input successful") {
            DomActionOutcome::Success => {
                create_rich_response(&service, &browser_session_id, "Input successful").await
            }
            DomActionOutcome::NotFound => {
                let suggestions = suggest_selectors(&service, &browser_session_id).await;
                Ok(operation_failed_error(
                    "Input text",
                    &format!("Element with selector '{}' not found{}", selector, suggestions),
                    vec![
                        "Verify the selector targets an input/textarea element".to_string(),
                        "The element might be lazy-loaded. Use `scrollPage` to load more content down the page.".to_string(),
                        "Use browser__listInteractable to find valid selectors".to_string(),
                    ],
                    ToolGroup::Browser,
                ))
            }
            DomActionOutcome::NotVisible => Ok(operation_failed_error(
                "Input text",
                &format!("Element with selector '{}' is not visible", selector),
                vec![
                    "The input is hidden. Use `browser__getPageContent({})` to find the form section or toggle that contains it.".to_string(),
                    "The element might be lazy-loaded or off-screen. Use `scrollPage` to potentially trigger its visibility.".to_string(),
                    "Use `browser__clickElement` on the parent container or toggle to reveal the input.".to_string(),
                ],
                ToolGroup::Browser,
            )),
            DomActionOutcome::Other(message) => Ok(operation_failed_error(
                "Input text",
                &format!(
                    "Unexpected input result for selector '{}': {}",
                    selector, message
                ),
                vec![
                    "Verify the selector targets an input/textarea/contenteditable element"
                        .to_string(),
                    "Use browser__listInteractable with filterType='semantic_input'".to_string(),
                    "On userChrome, reload the Chrome extension after updating LibrAgent".to_string(),
                ],
                ToolGroup::Browser,
            )),
        },
        Err(e) => Ok(operation_failed_error(
            "Input text",
            &e,
            vec![
                "Verify the selector targets an input/textarea element".to_string(),
                "Try using `scrollPage` to reveal lazy-loaded elements".to_string(),
                "Use browser__listInteractable with filterType='semantic_input'".to_string(),
                "On userChrome, reload the Chrome extension after updating LibrAgent (Unsupported method: inputText means a stale service worker)".to_string(),
            ],
            ToolGroup::Browser,
        )),
    }
}

pub async fn scroll_page(server: &BrowserServer, args: Value) -> Result<MCPResult, String> {
    let service = server.get_browser_service()?;
    let browser_session_id = match require_browser_session_id(server, "scrolling")? {
        Ok(id) => id,
        Err(err_result) => return Ok(err_result),
    };

    let x = match args.get("x").and_then(|v| v.as_f64()) {
        Some(x_val) => x_val,
        Option::None => return Ok(missing_param_error("x", ToolGroup::Browser)),
    };
    let y = match args.get("y").and_then(|v| v.as_f64()) {
        Some(y_val) => y_val,
        Option::None => return Ok(missing_param_error("y", ToolGroup::Browser)),
    };

    let script = format!("window.scrollTo({}, {}); 'Scrolled'", x, y);
    let result = match service.execute_script(&browser_session_id, &script).await {
        Ok(res) => res,
        Err(e) => {
            return Ok(operation_failed_error(
                "Scroll page",
                &e,
                vec![
                    "Verify the browser session is active".to_string(),
                    "Check if the page has scrollable content".to_string(),
                ],
                ToolGroup::Browser,
            ))
        }
    };

    create_rich_response(&service, &browser_session_id, &result).await
}

pub async fn list_interactable(server: &BrowserServer, args: Value) -> Result<MCPResult, String> {
    let service = server.get_browser_service()?;
    let browser_session_id = match require_browser_session_id(server, "listing elements")? {
        Ok(id) => id,
        Err(err_result) => return Ok(err_result),
    };

    let filter_type = args
        .get("filterType")
        .and_then(|v| v.as_str())
        .unwrap_or("semantic_clickable");
    let scope = args
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("viewport");

    // Proactive filterType validation
    let valid_filters = ["semantic_clickable", "semantic_input", "all_focusable"];
    if !valid_filters.contains(&filter_type) {
        return Ok(invalid_input_error(
            &format!(
                "Invalid filterType: '{}'. Must be one of: {}",
                filter_type,
                valid_filters.join(", ")
            ),
            ToolGroup::Browser,
        ));
    }

    let script = get_filter_script(filter_type, scope);
    let result_json = match service.execute_script(&browser_session_id, &script).await {
        Ok(res) => res,
        Err(e) => {
            return Ok(operation_failed_error(
                "List interactable elements",
                &e,
                vec![
                    "Verify the browser session is active".to_string(),
                    "Ensure the page has fully loaded".to_string(),
                    "Try `browser__getPageContent({})` first to see page structure".to_string(),
                ],
                ToolGroup::Browser,
            ))
        }
    };

    // Parse and format results
    let formatted_text = match format_interactive_elements(&result_json, filter_type, scope) {
        Ok(text) => text,
        Err(e) => {
            return Ok(operation_failed_error(
                "Format interactable elements",
                &e,
                vec![
                    "The page may have returned unexpected data".to_string(),
                    "If the page is stale or broken, use `browser__navigateToUrl` with a URL to replace the current page in this session.".to_string(),
                    "Use `browser__getPageContent({})` to verify page structure".to_string(),
                ],
                ToolGroup::Browser,
            ))
        }
    };

    let hint = SuccessHint::new(
        formatted_text,
        vec![
            "Use `browser__clickElement` with the selector.".to_string(),
            "If the target is off-screen, use `scrollPage` to bring it into the viewport."
                .to_string(),
            "Use `browser__getPageContent({})` to see the full page structure regardless of scroll position."
                .to_string(),
        ],
    );
    Ok(hint.to_mcp_result())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_script_builds_name_aware_unique_selectors() {
        let script = get_filter_script("semantic_input", "viewport");
        assert!(
            script.contains("getAttribute('name')"),
            "selector builder must read name attributes"
        );
        assert!(
            script.contains("[name=\""),
            "selector builder must emit name-based CSS"
        );
        assert!(
            script.contains("nth-of-type"),
            "selector builder must fall back to nth-of-type"
        );
        assert!(
            script.contains("name: el.getAttribute('name')"),
            "listed attributes must include name for agent readability"
        );
        assert!(
            script.contains("let fallback"),
            "non-unique name must continue the chain via fallback, not early-return"
        );
        assert!(
            script.contains("closest('[id]')"),
            "nth-of-type must try an id-bearing ancestor before unscoped relative"
        );
        assert!(
            script.contains("if (isUnique(relative)) return relative"),
            "unscoped nth-of-type must only be emitted when unique"
        );
        for line in script.lines() {
            let trimmed = line.trim();
            if trimmed == "return byName;" || trimmed == "return byNameValue;" {
                panic!("unconditional mid-chain return of non-unique name selector: {trimmed}");
            }
            if trimmed.contains("return byName;") {
                assert!(
                    trimmed.contains("isUnique(byName)"),
                    "return byName must be gated by isUnique: {trimmed}"
                );
            }
            if trimmed.contains("return byNameValue;") {
                assert!(
                    trimmed.contains("isUnique(byNameValue)"),
                    "return byNameValue must be gated by isUnique: {trimmed}"
                );
            }
        }
    }

    #[test]
    fn format_interactive_elements_preserves_name_selectors() {
        let json = r#"[
            {"index":0,"tag":"input","text":"","attributes":{"name":"custname","type":"text"},"selector":"input[name=\"custname\"]"},
            {"index":1,"tag":"input","text":"","attributes":{"name":"size","type":"radio","value":"small"},"selector":"input[name=\"size\"][value=\"small\"]"}
        ]"#;
        let formatted =
            format_interactive_elements(json, "semantic_input", "viewport").expect("format");
        assert!(formatted.contains("Selector: input[name=\"custname\"]"));
        assert!(formatted.contains("Selector: input[name=\"size\"][value=\"small\"]"));
        assert!(formatted.contains("name=\"custname\""));
    }

    #[test]
    fn classify_dom_action_result_requires_exact_tokens() {
        assert!(matches!(
            classify_dom_action_result("Clicked element", "Clicked element"),
            DomActionOutcome::Success
        ));
        assert!(matches!(
            classify_dom_action_result("\"Input successful\"", "Input successful"),
            DomActionOutcome::Success
        ));
        assert!(matches!(
            classify_dom_action_result("Element not found", "Clicked element"),
            DomActionOutcome::NotFound
        ));
        assert!(matches!(
            classify_dom_action_result("Element not visible", "Input successful"),
            DomActionOutcome::NotVisible
        ));
        // Substring / echoed phrases must not count as success.
        assert!(matches!(
            classify_dom_action_result("Failed while Clicked element", "Clicked element"),
            DomActionOutcome::Other(_)
        ));
        assert!(matches!(
            classify_dom_action_result("null", "Input successful"),
            DomActionOutcome::Other(_)
        ));
        assert!(matches!(
            classify_dom_action_result("", "Clicked element"),
            DomActionOutcome::Other(_)
        ));
    }

    #[test]
    fn format_interactive_elements_null_explains_csp_limit() {
        let formatted =
            format_interactive_elements("null", "semantic_clickable", "viewport").expect("format");
        assert!(formatted.contains("Interactable discovery unavailable"));
        assert!(formatted.contains("userChrome"));
        assert!(!formatted.contains("No semantic clickable elements found"));
    }
}
