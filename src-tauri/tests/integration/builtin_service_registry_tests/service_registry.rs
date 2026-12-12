// Builtin service registry integrity tests.
//
// Test bodies moved verbatim from the former monolith (#3446).
use super::harness::*;

#[test]
fn tool_is_enabled_even_with_empty_alias_list() {
    // Empty explicit list → only core aliases should be enabled.
    let config = mock_agent_config(Some(vec![]));
    let tool_ids = extract_builtin_tool_ids(&config);
    assert!(
        tool_ids.contains(&"tool".to_string()),
        "tool must be present even when allowedBuiltInServiceAliases is empty"
    );
}

// ─── Legacy alias migration regression tests ─────────────────────────────────

// ─── BuiltinServiceId serde stability tests ───────────────────────────────────
// Stable DB key requirement: serde value must never drift from the canonical name.
// If these fail, old DB records become unreadable.

/// Every BuiltinServiceId must serialize to its canonical name string.
/// The serialized form is the stable DB key — it must match `name()`.
#[test]
fn builtin_service_id_serializes_to_canonical_name() {
    let cases = [
        (BuiltinServiceId::Planning, "planning"),
        (BuiltinServiceId::Scratchpad, "scratchpad"),
        (BuiltinServiceId::Workspace, "workspace"),
        (BuiltinServiceId::Knowledge, "knowledge"),
        (BuiltinServiceId::History, "history"),
        (BuiltinServiceId::Agent, "agent"),
        (BuiltinServiceId::Skills, "skills"),
        (BuiltinServiceId::Playbook, "playbook"),
        (BuiltinServiceId::Attachments, "attachments"),
        (BuiltinServiceId::Ui, "ui"),
        (BuiltinServiceId::Browser, "browser"),
        (BuiltinServiceId::ScheduledTask, "scheduled_task"),
        (BuiltinServiceId::SetupWizard, "setup-wizard"),
        (BuiltinServiceId::Tool, "tool"),
        (BuiltinServiceId::Media, "media"),
        (BuiltinServiceId::Desktop, "desktop"),
    ];
    for (id, expected) in cases {
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(
            json,
            format!("\"{expected}\""),
            "{id:?} must serialize to {expected:?} (stable DB key)"
        );
        // name() must agree with the serde form
        assert_eq!(id.name(), expected, "{id:?}.name() must match canonical");
    }
}

// ─── Server name / registry regression tests ─────────────────────────────────
// Original bug: ContentStoreServer::name() returned "contentstore" while the
// registry had "attachments". All four tests below would have caught it.

/// Every concrete server NAME must be a recognised canonical in the registry.
#[test]
fn each_builtin_server_name_is_in_registry() {
    use tauri_mcp_agent_lib::mcp::builtin;

    let all_names: &[&str] = &[
        builtin::planning::NAME,
        builtin::scratchpad::NAME,
        builtin::workspace::NAME,
        builtin::knowledge::NAME,
        builtin::history::NAME,
        builtin::agent::NAME,
        builtin::skills::NAME,
        builtin::playbook::NAME,
        builtin::attachments::NAME,
        builtin::ui::NAME,
        builtin::browser::NAME,
        builtin::scheduled_task::NAME,
        builtin::setup_wizard::NAME,
        builtin::media::NAME,
        builtin::desktop::NAME,
        builtin::tool::NAME,
    ];

    for name in all_names {
        if name.is_empty() {
            continue;
        }
        assert!(
            canonicalize_builtin_service_alias(name).is_some(),
            "server NAME {name:?} is not in BUILTIN_SERVICE_REGISTRY – \
             fix the typo or add it to the registry",
        );
    }
}

/// No two servers may share the same canonical name.
#[test]
fn builtin_server_names_are_unique() {
    use tauri_mcp_agent_lib::mcp::builtin;

    let all_names: &[&str] = &[
        builtin::planning::NAME,
        builtin::scratchpad::NAME,
        builtin::workspace::NAME,
        builtin::knowledge::NAME,
        builtin::history::NAME,
        builtin::agent::NAME,
        builtin::skills::NAME,
        builtin::playbook::NAME,
        builtin::attachments::NAME,
        builtin::ui::NAME,
        builtin::browser::NAME,
        builtin::scheduled_task::NAME,
        builtin::setup_wizard::NAME,
        builtin::media::NAME,
        builtin::desktop::NAME,
        builtin::tool::NAME,
    ];

    let mut seen = std::collections::HashSet::new();
    for name in all_names {
        if name.is_empty() {
            continue;
        }
        assert!(seen.insert(*name), "duplicate server NAME {name:?}");
    }
}

/// BUILTIN_SERVICE_REGISTRY must not contain duplicate canonical entries.
#[test]
fn registry_has_no_duplicate_canonicals() {
    let mut seen = std::collections::HashSet::new();
    for entry in BUILTIN_SERVICE_REGISTRY {
        assert!(
            seen.insert(entry.canonical),
            "duplicate canonical {:?} in BUILTIN_SERVICE_REGISTRY",
            entry.canonical,
        );
    }
}

/// Server list and registry must stay in sync.
/// Catches: registry entry added but no server implements it (or vice-versa).
#[test]
fn registry_and_server_list_are_in_sync() {
    use tauri_mcp_agent_lib::mcp::builtin;

    for entry in BUILTIN_SERVICE_REGISTRY {
        let name = match entry.variant {
            BuiltinServiceId::Planning => builtin::planning::NAME,
            BuiltinServiceId::Scratchpad => builtin::scratchpad::NAME,
            BuiltinServiceId::Workspace => builtin::workspace::NAME,
            BuiltinServiceId::Agent => builtin::agent::NAME,
            BuiltinServiceId::Knowledge => builtin::knowledge::NAME,
            BuiltinServiceId::History => builtin::history::NAME,
            BuiltinServiceId::Skills => builtin::skills::NAME,
            BuiltinServiceId::Playbook => builtin::playbook::NAME,
            BuiltinServiceId::Attachments => builtin::attachments::NAME,
            BuiltinServiceId::Ui => builtin::ui::NAME,
            BuiltinServiceId::Browser => builtin::browser::NAME,
            BuiltinServiceId::ScheduledTask => builtin::scheduled_task::NAME,
            BuiltinServiceId::SetupWizard => builtin::setup_wizard::NAME,
            BuiltinServiceId::Tool => builtin::tool::NAME,
            BuiltinServiceId::Media => builtin::media::NAME,
            BuiltinServiceId::Desktop => builtin::desktop::NAME,
        };

        if name.is_empty() {
            continue;
        }

        assert_eq!(
            name, entry.canonical,
            "Server NAME constant for {:?} must match registry canonical",
            entry.variant
        );
    }
}
