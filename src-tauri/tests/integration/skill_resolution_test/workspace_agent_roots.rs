//! Workspace-root discovery and agent-skill auto-discovery (#3686
//! split of the 835-line `skill_resolution_test.rs`): agent skill
//! directories under the workspace root (`.agents/skills` and the
//! other agent dirs), `collect_allowed_skill_roots`, and the
//! nested-directory fallback. Test bodies are verbatim copies; the
//! shared fixture `create_skill` lives in the facade module.

use super::create_skill;
use std::fs;
use tauri_mcp_agent_lib::services::skill_service::resolve_skills;
use tempfile::TempDir;

#[tokio::test]
async fn test_resolve_skills_agent_auto_discover() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let project_root = TempDir::new().unwrap();

    // workspace_dir = project_root/.libragent/skills
    let workspace_dir = project_root.path().join(".libragent").join("skills");
    fs::create_dir_all(&workspace_dir).unwrap();

    // Create an agent skill in project_root/.agents/skills/my-agent-skill
    let agent_skills_dir = project_root.path().join(".agents").join("skills");
    create_skill(
        &agent_skills_dir,
        "my-agent-skill",
        "Agent Skill",
        "Description Agent",
    );

    let result = resolve_skills(
        system.path().to_owned(),
        user.path().to_owned(),
        None,
        Some(workspace_dir),
        None,
    )
    .await
    .unwrap();

    // The agent skill should be auto-discovered
    let agent_skill = result.iter().find(|s| s.name == "Agent Skill");
    assert!(agent_skill.is_some());
    let s = agent_skill.unwrap();
    assert_eq!(s.description, "Description Agent");
    assert_eq!(s.source.as_deref(), Some("agent_import"));
    assert_eq!(s.origin.as_deref(), Some("agent"));
    assert_eq!(s.alias_path, None);
}

#[tokio::test]
async fn test_resolve_skills_agent_auto_discover_all_patterns() {
    let patterns = [
        ".agents/skills",
        ".gemini/skills",
        ".copilot/skills",
        ".cursor/skills",
        ".windsurf/skills",
        ".claude/skills",
        ".cline/skills",
        ".continue/skills",
    ];
    for pattern in &patterns {
        let system = TempDir::new().unwrap();
        let user = TempDir::new().unwrap();
        let project_root = TempDir::new().unwrap();

        // workspace_dir = project_root/.libragent/skills
        let workspace_dir = project_root.path().join(".libragent").join("skills");
        fs::create_dir_all(&workspace_dir).unwrap();

        // Create agent skill in project_root/<pattern>/test-skill
        let agent_skills_dir = project_root.path().join(pattern);
        create_skill(
            &agent_skills_dir,
            "test-skill",
            "Test Skill",
            &format!("From {}", pattern),
        );

        let result = resolve_skills(
            system.path().to_owned(),
            user.path().to_owned(),
            None,
            Some(workspace_dir),
            None,
        )
        .await
        .unwrap();

        let skill = result.iter().find(|s| s.name == "Test Skill");
        assert!(
            skill.is_some(),
            "Failed to discover skill under {}",
            pattern
        );
        assert_eq!(skill.unwrap().description, format!("From {}", pattern));
    }
}

#[tokio::test]
async fn test_collect_allowed_skill_roots_includes_agent_dirs() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let project_root = TempDir::new().unwrap();

    let workspace_dir = project_root.path().join(".libragent").join("skills");
    fs::create_dir_all(&workspace_dir).unwrap();

    let agent_dir = project_root.path().join(".agents").join("skills");
    fs::create_dir_all(&agent_dir).unwrap();

    use tauri_mcp_agent_lib::services::skill_service::collect_allowed_skill_roots;
    let roots = collect_allowed_skill_roots(
        system.path().to_owned(),
        user.path().to_owned(),
        None,
        Some(workspace_dir),
    );

    assert!(roots.iter().any(|r| r == &agent_dir));
}

#[tokio::test]
async fn test_resolve_skills_workspace_root_fallback() {
    let system = TempDir::new().unwrap();
    let user = TempDir::new().unwrap();
    let project_root = TempDir::new().unwrap();

    // Create a deeply nested directory with NO .git or .libragent folder anywhere in parent tree
    let nested_dir = project_root
        .path()
        .join("dir1")
        .join("dir2")
        .join("dir3")
        .join("dir4")
        .join("dir5")
        .join("dir6")
        .join("dir7")
        .join("dir8")
        .join("dir9")
        .join("dir10");
    fs::create_dir_all(&nested_dir).unwrap();

    // Invoking resolve_skills on this directory should not crash or loop infinitely,
    // and should gracefully return Ok (likely empty because no agent skills exist there)
    let result = resolve_skills(
        system.path().to_owned(),
        user.path().to_owned(),
        None,
        Some(nested_dir),
        None,
    )
    .await;

    assert!(result.is_ok());
}
