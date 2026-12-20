//! Name-collision precedence (#3686 split of the 835-line
//! `skill_resolution_test.rs`): when skills share a name across
//! layers, which version wins — workspace over agent over user over
//! system, assistant over global. Test bodies are verbatim copies;
//! the shared fixture `create_skill` lives in the facade module.

use super::create_skill;
use std::fs;
use tauri_mcp_agent_lib::services::skill_service::resolve_skills;
use tempfile::TempDir;

#[tokio::test]
async fn test_resolve_skills_same_name_collision_prefers_assistant() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let assistant = TempDir::new().unwrap();

    // Global "Shared Skill"
    create_skill(
        system.path(),
        "shared-skill",
        "Shared Skill",
        "Global version",
    );
    // Assistant "Shared Skill" — same name, different description
    create_skill(
        assistant.path(),
        "shared-skill",
        "Shared Skill",
        "Assistant version",
    );

    let result = resolve_skills(
        system.path().to_owned(),
        user.path().to_owned(),
        Some(assistant.path().to_owned()),
        None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].name, "Shared Skill");
    assert_eq!(result[0].description, "Assistant version");
    assert_eq!(result[0].source.as_deref(), Some("assistant"));
}

#[tokio::test]
async fn test_resolve_skills_same_name_collision_prefers_workspace() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let assistant = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    let workspace_dir = workspace.path().join(".libragent").join("skills");
    fs::create_dir_all(&workspace_dir).unwrap();

    create_skill(
        system.path(),
        "shared-skill",
        "Shared Skill",
        "Global version",
    );
    create_skill(
        assistant.path(),
        "shared-skill",
        "Shared Skill",
        "Assistant version",
    );
    create_skill(
        &workspace_dir,
        "shared-skill",
        "Shared Skill",
        "Workspace version",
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

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].description, "Workspace version");
    assert_eq!(result[0].source.as_deref(), Some("workspace"));
}

#[tokio::test]
async fn test_resolve_skills_same_name_collision_prefers_user_over_system() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();

    create_skill(
        system.path(),
        "shared-skill",
        "Shared Skill",
        "System version",
    );
    create_skill(user.path(), "shared-skill", "Shared Skill", "User version");

    let result = resolve_skills(
        system.path().to_owned(),
        user.path().to_owned(),
        None,
        None,
        None,
    )
    .await
    .unwrap();

    assert_eq!(result.len(), 1);
    assert_eq!(result[0].description, "User version");
    assert_eq!(result[0].source.as_deref(), Some("global"));
    assert_eq!(result[0].origin.as_deref(), Some("user"));
}

#[tokio::test]
async fn test_resolve_skills_same_name_collision_agent_precedence() {
    // Case A: workspace vs agent vs user vs system -> workspace wins
    {
        let system = TempDir::new().unwrap();
        let user = TempDir::new().unwrap();
        let project_root = TempDir::new().unwrap();
        let workspace_dir = project_root.path().join(".libragent").join("skills");
        fs::create_dir_all(&workspace_dir).unwrap();

        create_skill(system.path(), "shared", "Shared", "System version");
        create_skill(user.path(), "shared", "Shared", "User version");
        let agent_skills_dir = project_root.path().join(".agents").join("skills");
        create_skill(&agent_skills_dir, "shared", "Shared", "Agent version");
        create_skill(&workspace_dir, "shared", "Shared", "Workspace version");

        let result = resolve_skills(
            system.path().to_owned(),
            user.path().to_owned(),
            None,
            Some(workspace_dir),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].description, "Workspace version");
    }

    // Case B: agent vs user vs system (without workspace skill) -> agent wins
    {
        let system = TempDir::new().unwrap();
        let user = TempDir::new().unwrap();
        let project_root = TempDir::new().unwrap();
        let workspace_dir = project_root.path().join(".libragent").join("skills");
        fs::create_dir_all(&workspace_dir).unwrap();

        create_skill(system.path(), "shared", "Shared", "System version");
        create_skill(user.path(), "shared", "Shared", "User version");
        let agent_skills_dir = project_root.path().join(".agents").join("skills");
        create_skill(&agent_skills_dir, "shared", "Shared", "Agent version");

        let result = resolve_skills(
            system.path().to_owned(),
            user.path().to_owned(),
            None,
            Some(workspace_dir),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].description, "Agent version");
    }

    // Case C: user vs system (without agent skill) -> user wins
    {
        let system = TempDir::new().unwrap();
        let user = TempDir::new().unwrap();
        let project_root = TempDir::new().unwrap();
        let workspace_dir = project_root.path().join(".libragent").join("skills");
        fs::create_dir_all(&workspace_dir).unwrap();

        create_skill(system.path(), "shared", "Shared", "System version");
        create_skill(user.path(), "shared", "Shared", "User version");

        let result = resolve_skills(
            system.path().to_owned(),
            user.path().to_owned(),
            None,
            Some(workspace_dir),
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].description, "User version");
    }
}
