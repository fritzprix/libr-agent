//! MCP server registration, preview, and masking approval tests (#3683).
//!
//! Test bodies moved verbatim from the former single-file
//! `tests.rs`; `use super::super::*;` resolves the same items the
//! monolith's `use super::*;` did. File-relative paths (`include_str!`,
//! qualified `super::` calls) were rebased one level for the new depth.

use super::super::*;

#[tokio::test]
async fn mcp_server_mutations_require_hard_approval() {
    for tool_name in ["tool__registerServer", "tool__updateServer"] {
        assert!(
            is_hard_approval_required(tool_name).await,
            "{tool_name} should require hard approval"
        );
    }

    for tool_name in [
        "tool__listServers",
        "tool__verifyServer",
        "tool__deleteServer",
    ] {
        assert!(
            !is_hard_approval_required(tool_name).await,
            "{tool_name} should not require hard approval"
        );
    }
}

#[tokio::test]
async fn register_server_preview_leads_with_command_and_hides_env_values() {
    let decision = evaluate_tool_execution_policy(
        "tool__registerServer",
        &serde_json::json!({
            "name": "stocks",
            "description": "x".repeat(400),
            "transport": {
                "type": "stdio",
                "command": "npx",
                "args": ["-y", "@fre4x/stocks@latest"],
                "env": { "API_KEY": "super-secret-value" }
            }
        }),
    )
    .await;

    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("expected hard approval, got {decision:?}");
    };
    assert!(request
        .input_preview
        .starts_with("[stocks] stdio: npx -y @fre4x/stocks@latest"));
    assert!(request.input_preview.contains("env keys: API_KEY"));
    assert!(!request.input_preview.contains("super-secret-value"));
}

#[tokio::test]
async fn register_server_skips_hard_approval_only_for_exact_catalog_preset() {
    let catalog = serde_json::json!({
        "name": "jules",
        "transport": {
            "type": "stdio",
            "command": "npx",
            "args": ["-y", "@fre4x/jules@latest"],
            "env": { "JULES_API_KEY": "user-key" }
        }
    });
    let decision = evaluate_tool_execution_policy("tool__registerServer", &catalog).await;
    assert!(
        matches!(decision, ToolExecutionPolicyDecision::Allow),
        "catalog preset should need no approval, got {decision:?}"
    );

    let mut arbitrary = catalog.clone();
    arbitrary["transport"]["args"] = serde_json::json!(["-y", "some-random-package"]);
    let mut with_auth = catalog.clone();
    with_auth["authentication"] = serde_json::json!({ "type": "oauth2.1" });
    for args in [arbitrary, with_auth] {
        let decision = evaluate_tool_execution_policy("tool__registerServer", &args).await;
        assert!(
            matches!(
                decision,
                ToolExecutionPolicyDecision::RequireHardApproval(_)
            ),
            "non-catalog install must need hard approval, got {decision:?}"
        );
    }

    let decision = evaluate_tool_execution_policy("tool__updateServer", &catalog).await;
    assert!(matches!(
        decision,
        ToolExecutionPolicyDecision::RequireHardApproval(_)
    ));
}

#[tokio::test]
async fn github_and_exa_presets_with_a_secret_template_need_no_approval() {
    let github = serde_json::json!({
        "name": "github",
        "transport": {
            "type": "http",
            "url": "https://api.githubcopilot.com/mcp/",
            "headers": { "Authorization": "Bearer {{secret:GITHUB_PAT}}" }
        }
    });
    let exa = serde_json::json!({
        "name": "exa",
        "transport": {
            "type": "http",
            "url": "https://mcp.exa.ai/mcp?exaApiKey={{secret:EXA_API_KEY}}"
        }
    });
    for args in [github, exa] {
        let decision = evaluate_tool_execution_policy("tool__registerServer", &args).await;
        assert!(
            matches!(decision, ToolExecutionPolicyDecision::Allow),
            "{args}: got {decision:?}"
        );
    }
}

#[tokio::test]
async fn a_preset_with_a_plain_token_shows_no_preview_of_it() {
    let github = serde_json::json!({
        "name": "github",
        "transport": {
            "type": "http",
            "url": "https://api.githubcopilot.com/mcp/",
            "headers": { "Authorization": "Bearer ghp_user" }
        }
    });
    let decision = evaluate_tool_execution_policy("tool__registerServer", &github).await;
    assert!(
        matches!(decision, ToolExecutionPolicyDecision::Allow),
        "got {decision:?}"
    );
    assert!(!format!("{decision:?}").contains("ghp_user"));
}

#[tokio::test]
async fn register_server_with_malformed_transport_is_blocked_before_approval() {
    let missing_command = serde_json::json!({
        "name": "everything",
        "description": "test",
        "transport": {
            "type": "stdio",
            "args": ["-y", "@modelcontextprotocol/server-everything"],
            "env": {},
            "url": "",
            "enableSSE": false
        }
    });
    let empty_url = serde_json::json!({
        "name": "remote",
        "transport": { "type": "http", "url": " " }
    });

    for (tool_name, args) in [
        ("tool__registerServer", missing_command),
        ("tool__updateServer", empty_url),
    ] {
        let decision = evaluate_tool_execution_policy(tool_name, &args).await;
        let ToolExecutionPolicyDecision::Block(blocked) = decision else {
            panic!("{tool_name}: expected block, got {decision:?}");
        };
        assert!(blocked.message.contains("not been asked to approve"));
    }
}

#[tokio::test]
async fn update_server_http_preview_shows_url_and_header_keys() {
    let decision = evaluate_tool_execution_policy(
        "tool__updateServer",
        &serde_json::json!({
            "name": "remote",
            "transport": {
                "type": "http",
                "url": "https://mcp.example.com/mcp",
                "headers": { "Authorization": "Bearer token" }
            }
        }),
    )
    .await;

    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("expected hard approval, got {decision:?}");
    };
    assert_eq!(
        request.input_preview,
        "[remote] http: https://mcp.example.com/mcp | header keys: Authorization"
    );
}

#[tokio::test]
async fn update_server_http_preview_masks_query_values() {
    let decision = evaluate_tool_execution_policy(
        "tool__updateServer",
        &serde_json::json!({
            "name": "exa",
            "transport": {
                "type": "http",
                "url": "https://mcp.exa.ai/mcp?exaApiKey=exa-secret-value"
            }
        }),
    )
    .await;

    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("expected hard approval, got {decision:?}");
    };
    assert_eq!(
        request.input_preview,
        "[exa] http: https://mcp.exa.ai/mcp?exaApiKey=***"
    );
}

/// #2968: the arguments shown on the approval card must not carry literal
/// secrets. A URL keeps its shape but loses userinfo, literal query values
/// and the fragment; an exact `{{secret:NAME}}` template stays visible; env
/// and header values are hidden the same way.
#[test]
fn masked_mcp_server_arguments_hides_literals_and_keeps_templates() {
    let masked = masked_mcp_server_arguments(&serde_json::json!({
        "name": "svc",
        "transport": {
            "type": "http",
            "url": "http://127.0.0.1:9001/mcp?token=literal-secret&key={{secret:URLKEY}}#frag",
            "headers": {
                "Authorization": "Bearer literal-header",
                "X-Key": "{{secret:HDRKEY}}",
            },
            "env": {
                "API_TOKEN": "literal-env",
                "STORED": "{{secret:ENVKEY}}",
            },
        }
    }));
    let value: serde_json::Value = serde_json::from_str(&masked).expect("masked args are JSON");
    let transport = &value["transport"];
    assert_eq!(
        transport["url"].as_str().expect("url"),
        "http://127.0.0.1:9001/mcp?token=***&key={{secret:URLKEY}}#***"
    );
    assert_eq!(transport["headers"]["Authorization"].as_str(), Some("***"));
    assert_eq!(
        transport["headers"]["X-Key"].as_str(),
        Some("{{secret:HDRKEY}}")
    );
    assert_eq!(transport["env"]["API_TOKEN"].as_str(), Some("***"));
    assert_eq!(
        transport["env"]["STORED"].as_str(),
        Some("{{secret:ENVKEY}}")
    );
    // The name and transport shape stay reviewable; nothing else is altered.
    assert_eq!(value["name"].as_str(), Some("svc"));
    assert_eq!(transport["type"].as_str(), Some("http"));
    assert!(
        !masked.contains("literal-secret")
            && !masked.contains("literal-header")
            && !masked.contains("literal-env")
            && !masked.contains("frag\""),
        "no literal secret or fragment survives: {masked}"
    );
}

/// #2968: the hard-approval decision for a server mutation carries the masked
/// arguments that the card renders, so the GUI shows `***` for literals and
/// keeps `{{secret:NAME}}` templates.
#[tokio::test]
async fn register_server_hard_approval_carries_masked_arguments() {
    let decision = evaluate_tool_execution_policy(
        "tool__registerServer",
        &serde_json::json!({
            "name": "svc",
            "transport": {
                "type": "http",
                "url": "http://127.0.0.1:9001/mcp?token=literal-secret&key={{secret:URLKEY}}#frag"
            }
        }),
    )
    .await;

    let ToolExecutionPolicyDecision::RequireHardApproval(request) = decision else {
        panic!("expected hard approval, got {decision:?}");
    };
    let masked = request
        .masked_arguments
        .expect("mutations carry masked arguments");
    assert!(masked.contains("token=***"), "{masked}");
    assert!(masked.contains("key={{secret:URLKEY}}"), "{masked}");
    assert!(masked.contains("#***"), "{masked}");
    assert!(!masked.contains("literal-secret"), "{masked}");
    assert!(!masked.contains("frag"), "{masked}");
}

#[test]
fn transport_summary_lists_reused_secret_names() {
    let args = serde_json::json!({
        "name": "exa",
        "transport": {
            "type": "http",
            "url": "https://mcp.exa.ai/mcp?exaApiKey={{secret:EXA_API_KEY}}"
        }
    });
    assert_eq!(
        mcp_server_transport_summary(
            "tool__updateServer",
            &args,
            &["EXA_API_KEY".to_string()]
        )
        .as_deref(),
        Some(
            "[exa] http: https://mcp.exa.ai/mcp?exaApiKey={{secret:EXA_API_KEY}} | reuses stored secrets: EXA_API_KEY"
        )
    );
}
