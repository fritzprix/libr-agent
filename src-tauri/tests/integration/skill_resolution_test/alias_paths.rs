//! Alias paths (#3686 split of the 835-line `skill_resolution_test.rs`):
//! managed layers receive `@*-skills/...` alias paths, and
//! `extract_skill_alias_relative_path` parses alias references.
//! Test bodies are verbatim copies; the shared fixture `create_skill`
//! lives in the facade module.

use super::create_skill;
use std::fs;
use tauri_mcp_agent_lib::services::skill_service::{
    extract_skill_alias_relative_path, resolve_skills, ASSISTANT_SKILLS_ALIAS_PREFIX,
    SYSTEM_SKILLS_ALIAS_PREFIX, USER_SKILLS_ALIAS_PREFIX, WORKSPACE_SKILLS_ALIAS_PREFIX,
};
use tempfile::TempDir;

#[tokio::test]
async fn test_resolve_skills_managed_layers_assign_alias_paths() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let assistant = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let workspace_dir = workspace.path().join(".libragent").join("skills");
    fs::create_dir_all(&workspace_dir).unwrap();

    create_skill(system.path(), "system-skill", "System Skill", "From system");
    create_skill(user.path(), "user-skill", "User Skill", "From user");
    create_skill(
        assistant.path(),
        "assistant-skill",
        "Assistant Skill",
        "From assistant",
    );
    create_skill(
        &workspace_dir,
        "workspace-skill",
        "Workspace Skill",
        "From workspace",
    );

    let result = resolve_skills(
        system.path().to_owned(),
        user.path().to_owned(),
        Some(assistant.path().to_owned()),
        Some(workspace_dir),
        None,
    )
    .await
    .unwrap();

    let expected = [
        ("Assistant Skill", ASSISTANT_SKILLS_ALIAS_PREFIX),
        ("System Skill", SYSTEM_SKILLS_ALIAS_PREFIX),
        ("User Skill", USER_SKILLS_ALIAS_PREFIX),
        ("Workspace Skill", WORKSPACE_SKILLS_ALIAS_PREFIX),
    ];

    for (skill_name, prefix) in expected {
        let skill = result
            .iter()
            .find(|skill| skill.name == skill_name)
            .expect("skill should exist");
        let alias = skill
            .alias_path
            .as_deref()
            .expect("managed skills should expose alias paths");
        assert!(
            alias.starts_with(prefix),
            "{skill_name} alias should start with {prefix}: {alias}"
        );
        assert!(
            alias.ends_with("/SKILL.md"),
            "{skill_name} alias should point at SKILL.md: {alias}"
        );
    }
}

#[test]
fn test_extract_skill_alias_relative_path() {
    // Canonical aliases
    assert_eq!(
        extract_skill_alias_relative_path("@system-skills"),
        Some(("@system-skills", "."))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@system-skills/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@system-skills\\telegram-cli\\SKILL.md"),
        Some(("@system-skills", "telegram-cli\\SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("  @system-skills/telegram-cli/SKILL.md  "),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );

    // Leading slash, backslash, ./, .\\
    assert_eq!(
        extract_skill_alias_relative_path("/@system-skills/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("\\@system-skills\\telegram-cli\\SKILL.md"),
        Some(("@system-skills", "telegram-cli\\SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("./@system-skills/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path(".\\@system-skills\\telegram-cli\\SKILL.md"),
        Some(("@system-skills", "telegram-cli\\SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("/workspace/@system-skills/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );

    // Umbrella @skills aliases
    assert_eq!(
        extract_skill_alias_relative_path("@skills/system"),
        Some(("@system-skills", "."))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@skills/system/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("/@skills/system/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("./@skills/system/telegram-cli/SKILL.md"),
        Some(("@system-skills", "telegram-cli/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@skills/user/my-skill/SKILL.md"),
        Some(("@user-skills", "my-skill/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@skills/workspace/team-skill/SKILL.md"),
        Some(("@workspace-skills", "team-skill/SKILL.md"))
    );
    assert_eq!(
        extract_skill_alias_relative_path("@skills/assistant/bot-skill/SKILL.md"),
        Some(("@assistant-skills", "bot-skill/SKILL.md"))
    );

    // Non-skill paths must return None
    assert_eq!(extract_skill_alias_relative_path("src/main.rs"), None);
    assert_eq!(
        extract_skill_alias_relative_path("/workspace/src/main.rs"),
        None
    );
    assert_eq!(extract_skill_alias_relative_path("/tmp/out.txt"), None);
    assert_eq!(extract_skill_alias_relative_path(""), None);
}
