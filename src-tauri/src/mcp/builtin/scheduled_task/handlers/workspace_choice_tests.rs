//! Unit tests for the `createScheduledTask` workspace choice resolver (#3264).

use serde_json::json;

use super::validate::resolve_workspace_choice;

fn caller_workspace() -> std::path::PathBuf {
    std::path::PathBuf::from("/home/caller/workspaces/caller-session")
}

#[test]
fn missing_field_errors_and_lists_the_three_values() {
    let error = resolve_workspace_choice(None, None).expect_err("missing field must fail");
    assert!(error.contains("workspaceOverride is required"), "{error}");
    assert!(error.contains("absolute path"), "{error}");
    assert!(error.contains("`current`"), "{error}");
    assert!(error.contains("`default`"), "{error}");
}

#[test]
fn non_string_or_empty_values_error() {
    for raw in [json!(null), json!(42), json!("   ")] {
        let error = resolve_workspace_choice(Some(&raw), None).expect_err("must fail");
        assert!(error.contains("workspaceOverride is required"), "{error}");
    }
}

#[test]
fn default_stores_no_override() {
    for raw in [json!("default"), json!("DEFAULT"), json!(" default ")] {
        let resolved = resolve_workspace_choice(Some(&raw), None).expect("default must resolve");
        assert_eq!(resolved, None, "{raw}");
    }
}

#[test]
fn current_resolves_to_caller_workspace() {
    let caller = caller_workspace();
    for token in ["current", ".", "inherit", "CURRENT", " Inherit "] {
        let resolved =
            resolve_workspace_choice(Some(&json!(token)), Some(&caller)).expect("must resolve");
        assert_eq!(
            resolved.as_deref(),
            Some("/home/caller/workspaces/caller-session"),
            "{token}"
        );
    }
}

#[test]
fn current_without_calling_session_errors() {
    let error = resolve_workspace_choice(Some(&json!("current")), None)
        .expect_err("`current` without a caller must fail");
    assert!(error.contains("requires a calling session"), "{error}");
}

#[test]
fn absolute_path_passes_through_trimmed() {
    let resolved = resolve_workspace_choice(Some(&json!("  /srv/project  ")), None)
        .expect("absolute path must resolve");
    assert_eq!(resolved.as_deref(), Some("/srv/project"));
}
