// Builtin alias extraction and public-surface tests.
//
// Test bodies moved verbatim from the former monolith (#3446).
use super::harness::*;

// ─── extract_builtin_tool_ids tests ──────────────────────────────────────────

/// Verify that core aliases are always present regardless of what the agent config says.
/// With the typed `Vec<BuiltinServiceId>` field, only valid aliases can appear in the
/// config — unknown strings are rejected at deserialisation time.
/// This test verifies that even when only optional aliases are explicitly requested,
/// all CORE aliases are still included in the result.
#[test]
fn extract_builtin_tool_ids_core_aliases_always_present_despite_unknown_inputs() {
    // Only "browser" (optional) is explicitly requested; core aliases must still appear.
    let config = mock_agent_config(Some(vec!["browser"]));
    let tool_ids = extract_builtin_tool_ids(&config);

    // These are present because they are CORE aliases, not because of alias normalization.
    assert!(
        tool_ids.contains(&"agent".to_string()),
        "agent is a core alias and must always be present"
    );
    assert!(
        tool_ids.contains(&"attachments".to_string()),
        "attachments is a core alias and must always be present"
    );
    // browser IS a recognised canonical and is optional — it's in the alias list, so it should be included.
    assert!(
        tool_ids.contains(&"browser".to_string()),
        "browser is a valid canonical alias and was explicitly requested"
    );
}

#[test]
fn extract_builtin_tool_ids_always_includes_core_aliases() {
    let config = mock_agent_config(Some(vec!["browser"]));
    let tool_ids = extract_builtin_tool_ids(&config);

    for alias in CORE_BUILTIN_SERVICE_ALIASES {
        let alias_str: &str = alias;
        assert!(
            tool_ids.contains(&alias_str.to_string()),
            "core alias {alias:?} must always be present"
        );
    }
    assert!(
        tool_ids.contains(&"browser".to_string()),
        "browser was explicitly requested and must be present"
    );
}

#[test]
fn runtime_allowed_builtin_aliases_from_value_keeps_explicit_lists_explicit_on_parse_failure() {
    let config = json!({
        "name": "Legacy Assistant",
        "systemPrompt": "You are helpful",
        "allowedBuiltInServiceAliases": ["workspace", "not-a-real-service"]
    });

    let effective = runtime_allowed_builtin_service_aliases_from_value(&config);

    assert!(effective.contains(&"workspace".to_string()));
    assert!(effective.contains(&"scratchpad".to_string()));
    // planning is optional — must not be injected when the explicit list omits it
    assert!(!effective.contains(&"planning".to_string()));
    assert!(!effective.contains(&"browser".to_string()));
    assert!(!effective.contains(&"knowledge".to_string()));
}

#[test]
fn runtime_allowed_builtin_aliases_from_value_keeps_optional_defaults_when_list_is_missing() {
    let config = json!({
        "name": "Default Assistant",
        "systemPrompt": "You are helpful"
    });

    let effective = runtime_allowed_builtin_service_aliases_from_value(&config);

    assert!(effective.contains(&"planning".to_string()));
    assert!(effective.contains(&"browser".to_string()));
    assert!(effective.contains(&"knowledge".to_string()));
    assert!(effective.contains(&"attachments".to_string()));
}

/// Regression: tool was registered as optional:false but omitted from
/// CORE_BUILTIN_SERVICE_ALIASES, so assistants with an explicit alias list
/// couldn't call tool tools ("Built-in server 'tool' not enabled").
/// This test ensures tool is always available even when only a single
/// unrelated optional service is requested.
#[test]
fn tool_is_always_enabled_for_any_explicit_alias_list() {
    // Only "browser" explicitly requested — tool must still be present
    // because it is a core alias.
    let config = mock_agent_config(Some(vec!["browser"]));
    let tool_ids = extract_builtin_tool_ids(&config);
    assert!(
        tool_ids.contains(&"tool".to_string()),
        "tool must always be present (it is a core alias), \
         but was missing when only 'browser' was in allowedBuiltInServiceAliases"
    );
}

#[test]
fn ui_public_surface_exposes_ask_user_and_report_result_only() {
    let tool_names: Vec<String> = ui_tools::all_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect();

    assert!(
        tool_names.contains(&"askUser".to_string()),
        "askUser must be on the public UI surface"
    );
    assert!(
        tool_names.contains(&"reportResult".to_string()),
        "reportResult must be on the public UI surface for explicit task completion"
    );
    assert!(
        !tool_names.contains(&"visualizeData".to_string()),
        "visualizeData should be hidden from the AI-facing UI surface"
    );
    assert!(
        !tool_names.contains(&"promptUser".to_string()),
        "promptUser must not be exposed on the AI-facing UI surface"
    );
    assert!(
        !tool_names.contains(&"presentContent".to_string()),
        "presentContent must not be exposed on the AI-facing UI surface"
    );
}

#[test]
fn agent_public_surface_uses_single_session_start_tool() {
    let tool_names: Vec<String> = agent_tools::all_tools()
        .into_iter()
        .map(|tool| tool.name)
        .collect();

    assert!(
        tool_names.contains(&"spawnSession".to_string()),
        "spawnSession must remain on the public agent surface"
    );
    assert!(
        !tool_names.contains(&"startSession".to_string()),
        "startSession must not remain on the public agent surface"
    );
    assert!(
        !tool_names.contains(&"spawnOrgAgent".to_string()),
        "spawnOrgAgent should not remain on the public agent surface"
    );
}

#[test]
fn scheduled_task_service_is_registered_as_core_builtin() {
    assert_eq!(
        BuiltinServiceId::from_alias("scheduled_task"),
        Some(BuiltinServiceId::ScheduledTask)
    );
    assert_eq!(
        BuiltinServiceId::from_alias("scheduled-task"),
        Some(BuiltinServiceId::ScheduledTask)
    );

    let entry = BUILTIN_SERVICE_REGISTRY
        .iter()
        .find(|entry| entry.variant == BuiltinServiceId::ScheduledTask)
        .expect("scheduled_task must be registered");

    assert_eq!(entry.canonical, "scheduled_task");
    assert!(
        !entry.optional,
        "scheduled_task should be a core builtin service"
    );
    assert!(
        CORE_BUILTIN_SERVICE_ALIASES.contains(&"scheduled_task"),
        "scheduled_task must be treated as core"
    );
}

#[test]
fn scheduled_task_static_tool_surface_is_exposed() {
    let tools = get_static_tools_for_server("scheduled_task");
    let tool_names: Vec<String> = tools.iter().map(|tool| tool.name.clone()).collect();

    assert_eq!(
        tools.len(),
        7,
        "scheduled_task should expose seven public tools"
    );
    for expected in [
        "scheduleCallback",
        "createScheduledTask",
        "listScheduledTasks",
        "getScheduledTask",
        "updateScheduledTask",
        "toggleScheduledTask",
        "deleteScheduledTask",
    ] {
        assert!(
            tool_names.iter().any(|name| name == expected),
            "missing scheduled_task tool: {expected}"
        );
    }

    let server_info = list_available_builtin_server_definitions()
        .into_iter()
        .find(|info| info.name == "scheduled_task")
        .expect("scheduled_task must appear in builtin server definitions");
    assert_eq!(server_info.tool_count, 7);
    assert_eq!(server_info.metadata.display_name, "Scheduled Tasks");
}
