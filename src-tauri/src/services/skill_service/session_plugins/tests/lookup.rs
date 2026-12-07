use super::*;

#[test]
fn matches_target_by_id_url_or_repo_name() {
    let record = PluginSourceRecord {
        manifest: PluginSourceManifest {
            mcp_servers: Vec::new(),
            mcp_approved: false,
            source_url: "https://github.com/obra/Superpowers/".to_string(),
            source_id: "plugin-0123456789abcdef".to_string(),
            skill_names: vec![],
            hooks: None,
            hooks_approved: false,
            approval_hashes: Default::default(),
            created_at: 0,
            plugin: None,
            hook_files: vec![],
            inline_hooks: vec![],
            enabled: true,
            installed_commit: None,
        },
        root_dir: PathBuf::new(),
    };
    assert!(matches_target(&record, "plugin-0123456789abcdef"));
    assert!(matches_target(
        &record,
        "https://github.com/obra/superpowers"
    ));
    assert!(matches_target(&record, "superpowers"));
    assert!(!matches_target(&record, "other"));
}

#[test]
fn enable_target_resolves_session_then_global() {
    let fx = fixture();
    let global = tempfile::tempdir().unwrap();
    let shared = "https://github.com/acme/shared";
    let shared_id = plugin_source_id(shared);
    write_source_manifest(&fx.dirs.plugins, &shared_id, shared, true);
    write_source_manifest(global.path(), &shared_id, shared, true);
    let global_only = "https://github.com/acme/global-only";
    let global_only_id = plugin_source_id(global_only);
    write_source_manifest(global.path(), &global_only_id, global_only, false);

    // Same source in both scopes: the session copy answers.
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), shared).unwrap(),
        (PluginScope::Session, shared_id.clone())
    );
    // Session plugins are matched by id and repo name too.
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), "shared").unwrap(),
        (PluginScope::Session, shared_id.clone())
    );
    // Nothing session-scoped matches, so the global copy answers.
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), "global-only").unwrap(),
        (PluginScope::Global, global_only_id.clone())
    );
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), global_only).unwrap(),
        (PluginScope::Global, global_only_id)
    );

    // Two session installs matching one name is ambiguous, not a guess.
    write_source_manifest(
        &fx.dirs.plugins,
        "plugin-1111111111111111",
        "https://github.com/other/shared",
        true,
    );
    let err = resolve_plugin_target(&fx.dirs, global.path(), "shared").unwrap_err();
    assert!(err.contains("ambiguous"), "{err}");

    // A target nothing knows is an error that says so.
    let err = resolve_plugin_target(&fx.dirs, global.path(), "missing").unwrap_err();
    assert!(err.contains("No plugin matching"), "{err}");
}

#[test]
fn overview_dedups_global_and_session_with_session_winning() {
    let fx = fixture();
    let repo = write_plugin_repo(fx.root.path(), "alpha", Some("session-hook"));
    install_from_dir(&fx, &repo, true).unwrap();
    let session_entry = &overview_for(&fx, Path::new("/nonexistent")).active[0];

    let global = tempfile::tempdir().unwrap();
    // Same source id as the session install => shadowed.
    write_global_source(
        global.path(),
        &session_entry.id,
        &session_entry.source_url,
        "global-hook",
    );
    // A different global plugin stays visible.
    write_global_source(
        global.path(),
        "plugin-0000000000000001",
        "https://github.com/o/other",
        "other",
    );

    let overview = overview_for(&fx, global.path());
    let scopes: Vec<_> = overview
        .active
        .iter()
        .map(|e| (e.id.as_str(), e.scope))
        .collect();
    assert_eq!(overview.active.len(), 2, "no duplicate entry: {scopes:?}");
    assert_eq!(overview.active[0].scope, PluginScope::Session);
    assert_eq!(overview.active[1].id, "plugin-0000000000000001");
    assert_eq!(overview.active[1].scope, PluginScope::Global);
}

/// #3289: a source record carrying a `.claude-plugin/plugin.json` display
/// name, for the pure `matches_target` assertions.
fn record_with_plugin_name(source_url: &str, plugin_name: &str) -> PluginSourceRecord {
    PluginSourceRecord {
        manifest: PluginSourceManifest {
            mcp_servers: Vec::new(),
            mcp_approved: false,
            source_url: source_url.to_string(),
            source_id: "plugin-0123456789abcdef".to_string(),
            skill_names: vec![],
            hooks: None,
            hooks_approved: false,
            approval_hashes: Default::default(),
            created_at: 0,
            plugin: Some(PluginMetadata {
                name: plugin_name.to_string(),
                version: None,
                description: None,
                author: None,
                homepage: None,
                repository: None,
                license: None,
                keywords: vec![],
            }),
            hook_files: vec![],
            inline_hooks: vec![],
            enabled: true,
            installed_commit: None,
        },
        root_dir: PathBuf::new(),
    }
}

/// #3289: the `plugin.json` display name resolves a `/plugin` target for a
/// git install whose name differs from the GitHub repository name, and the
/// id, URL, and repository-name branches keep working.
#[test]
fn matches_target_by_plugin_json_name() {
    let record = record_with_plugin_name("https://github.com/acme/superpowers-repo", "Superpowers");
    // The display name matches, case-insensitively like the repo name.
    assert!(matches_target(&record, "Superpowers"));
    assert!(matches_target(&record, "superpowers"));
    // The repository name, URL, and id branches keep working.
    assert!(matches_target(&record, "superpowers-repo"));
    assert!(matches_target(
        &record,
        "https://github.com/acme/SUPERPOWERS-REPO"
    ));
    assert!(matches_target(&record, "plugin-0123456789abcdef"));
    assert!(!matches_target(&record, "other"));
}

/// #3289: a `file://` install has no GitHub repository name; the
/// `plugin.json` display name is the human-readable target.
#[test]
fn matches_target_by_plugin_json_name_without_github_url() {
    let record = record_with_plugin_name("file:///C:/plugins/my-tool", "MyTool");
    assert!(matches_target(&record, "MyTool"));
    assert!(matches_target(&record, "mytool"));
    // Nothing else about the local path is a name.
    assert!(!matches_target(&record, "my-tool"));
}

/// #3289: `/plugin enable|disable|update` resolve a session install by its
/// `plugin.json` name — for a git URL whose name differs from the repository
/// name, and for a `file://` install with no repository name at all.
#[test]
fn resolve_target_by_plugin_json_name() {
    let fx = fixture();
    let global = tempfile::tempdir().unwrap();

    let url = "https://github.com/acme/superpowers-repo";
    let id = plugin_source_id(url);
    write_source_manifest_with_plugin_name(&fx.dirs.plugins, &id, url, true, Some("Superpowers"));
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), "Superpowers").unwrap(),
        (PluginScope::Session, id)
    );

    let local = "file:///C:/plugins/my-tool";
    let local_id = plugin_source_id(local);
    write_source_manifest_with_plugin_name(
        &fx.dirs.plugins,
        &local_id,
        local,
        true,
        Some("MyTool"),
    );
    assert_eq!(
        resolve_plugin_target(&fx.dirs, global.path(), "mytool").unwrap(),
        (PluginScope::Session, local_id)
    );
}

/// #3289: two installs sharing one `plugin.json` name stay ambiguous — the
/// name branch does not guess.
#[test]
fn two_installs_sharing_a_plugin_json_name_stay_ambiguous() {
    let fx = fixture();
    let global = tempfile::tempdir().unwrap();
    let url_a = "https://github.com/acme/shared-name";
    let url_b = "https://github.com/other/shared-name-fork";
    write_source_manifest_with_plugin_name(
        &fx.dirs.plugins,
        &plugin_source_id(url_a),
        url_a,
        true,
        Some("Shared"),
    );
    write_source_manifest_with_plugin_name(
        &fx.dirs.plugins,
        &plugin_source_id(url_b),
        url_b,
        true,
        Some("Shared"),
    );
    let err = resolve_plugin_target(&fx.dirs, global.path(), "Shared").unwrap_err();
    assert!(err.contains("ambiguous"), "{err}");
}
