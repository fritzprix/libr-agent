//! Skill Resolution Logic Integration Tests
//!
//! Tests additive skill resolution with deterministic precedence:
//! - workspace skills win over assistant/user/system on name collision
//! - assistant skills win over user/system on name collision
//! - user skills win over system on name collision
//! - non-colliding skills from all sources are preserved
//! - No dirs exist → returns empty vec
//! - Results are sorted by name
//!
//! The 835-line monolith was split into focused parts (#3686); the module
//! path `skill_resolution_test` stays stable for `integration/mod.rs`.
//! Boundaries:
//! - `global_resolution` — additive resolution without collisions: layer
//!   appearance, assistant fallback, empty directories, and ordering.
//! - `name_collisions` — precedence when skills share a name across layers.
//! - `workspace_agent_roots` — workspace-root discovery, agent-skill
//!   auto-discovery, and `collect_allowed_skill_roots`.
//! - `alias_paths` — alias-path assignment for managed layers and
//!   `extract_skill_alias_relative_path` parsing.
//! - `session_plugin_layer` — the session-plugin skills layer (#2942).
//!
//! `create_skill` is the shared fixture for every part; parts reach it via
//! `super::create_skill`.

use std::fs;
use std::path::Path;

mod alias_paths;
mod global_resolution;
mod name_collisions;
mod session_plugin_layer;
mod workspace_agent_roots;

/// Helper: create a SKILL.md with valid frontmatter at `dir/subdir/SKILL.md`
fn create_skill(dir: &Path, subdir: &str, name: &str, description: &str) {
    let skill_dir = dir.join(subdir);
    fs::create_dir_all(&skill_dir).unwrap();
    let content = format!(
        "---\nname: {}\ndescription: {}\n---\n# Content for {}\n",
        name, description, name
    );
    fs::write(skill_dir.join("SKILL.md"), content).unwrap();
}
