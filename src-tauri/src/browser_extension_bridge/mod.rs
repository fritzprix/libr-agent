//! Loopback WebSocket bridge for the LibrAgent Chrome MV3 extension (Load unpacked / Store).
//!
//! Session routing is explicit at `browser__createSession` via `browser=sidecar|userChrome`.
//! There is no silent auto-fallback between everyday Chrome and the sticky sidecar.

mod bridge;
mod messages;

pub use bridge::{page_state_from_extension_tab, ExtensionBridge};
pub use messages::{
    decode_reply, decode_request, resolve_backend_mode, resolve_bridge_port, resolve_bridge_token,
    ExtensionBridgeStatus, ExtensionMethod, ExtensionReply, ExtensionRequest, ExtensionTabState,
    DEFAULT_BRIDGE_PORT, DEV_BRIDGE_TOKEN,
};

use std::path::{Path, PathBuf};

/// Start this process's extension bridge (idempotent).
///
/// Each backend binds its own loopback port, falling back from
/// [`DEFAULT_BRIDGE_PORT`] when the preferred port is taken (#2858).
pub fn ensure_started() {
    ExtensionBridge::global().ensure_started();
}

pub fn status() -> ExtensionBridgeStatus {
    ExtensionBridge::global().status()
}

pub fn is_connected() -> bool {
    ExtensionBridge::global().is_connected()
}

/// Stage the bundled extension folder into the stable data directory at
/// startup (#3109 G1.1). Chrome loads that staged copy, so an app update
/// must not leave it running the previous extension until someone opens
/// Settings. Dev builds resolve the repo folder instead, so there is
/// nothing to stage and this is a no-op.
///
/// The directories are passed in, not read from the global app handle:
/// `setup_app` calls this before `init_app_handle` stores it, so a global
/// lookup here would silently skip the staging (#3109 G2.1).
pub fn stage_bundled_extension_at_startup(
    resource_dir: &Path,
    base_data_dir: &Path,
) -> Result<(), String> {
    for candidate in bundled_resource_candidates(resource_dir) {
        if candidate.join("manifest.json").is_file() {
            let absolute = candidate.canonicalize().unwrap_or(candidate);
            stage_bundled_extension(&absolute, base_data_dir)?;
            return Ok(());
        }
    }
    Ok(())
}

/// Absolute path to the Load unpacked extension folder, when resolvable.
///
/// Packaged builds carry the folder as a bundle resource whose mount path
/// changes on every run (AppImage), so the folder is staged into the stable
/// app data directory and that copy is returned (#3109).
pub fn extension_unpacked_path() -> Result<String, String> {
    for candidate in extension_path_candidates() {
        if candidate.join("manifest.json").is_file() {
            let absolute = candidate
                .canonicalize()
                .unwrap_or_else(|_| candidate.clone());
            let staged = stable_path_for_candidate(
                &absolute,
                app_resource_dir().as_deref(),
                app_base_data_dir().as_deref(),
            )?;
            return Ok(staged.display().to_string());
        }
    }
    Err(
        "Could not locate chrome-extension/ (expected next to the repo or app resources)"
            .to_string(),
    )
}

/// Where Tauri places the bundled extension folder.
///
/// `tauri.conf.json` bundles `../chrome-extension/**/*`; resources above the
/// config folder land under `_up_` in the resource directory, but the direct
/// layout is kept as a fallback candidate so either layout resolves.
fn bundled_resource_candidates(resource_dir: &Path) -> Vec<PathBuf> {
    vec![
        resource_dir.join("_up_").join("chrome-extension"),
        resource_dir.join("chrome-extension"),
    ]
}

/// The path to hand to Chrome for one located candidate: a folder inside
/// the bundle is staged into the stable data directory first, everything
/// else (the dev build's repo folder) is used as-is (#3109). A bundled
/// folder that cannot be staged is an error — handing out the bundle path
/// would give Chrome a location that changes on every AppImage run.
fn stable_path_for_candidate(
    absolute: &Path,
    resource_dir: Option<&Path>,
    base_data_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let Some(resource_dir) = resource_dir else {
        return Ok(absolute.to_path_buf());
    };
    let resource_dir = resource_dir
        .canonicalize()
        .unwrap_or_else(|_| resource_dir.to_path_buf());
    if !absolute.starts_with(&resource_dir) {
        return Ok(absolute.to_path_buf());
    }
    let base_data_dir = base_data_dir.ok_or_else(|| {
        "No app data directory to stage the bundled chrome-extension/ folder into".to_string()
    })?;
    stage_bundled_extension(absolute, base_data_dir)
}

fn app_resource_dir() -> Option<PathBuf> {
    let app = crate::state::get_app_handle()?;
    use tauri::Manager;
    app.path().resource_dir().ok()
}

fn app_base_data_dir() -> Option<PathBuf> {
    crate::session::get_session_manager()
        .ok()
        .map(|manager| manager.get_base_data_dir().clone())
}

/// Serializes staging so two overlapping calls never share the temporary
/// and backup folders: without it, a second call can delete the folder the
/// first is still copying into (#3109 G2.2). Staging is short-lived, so
/// holding this lock across the copy is acceptable.
static STAGING_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Copy the bundled extension folder into `<base_data_dir>/chrome-extension`
/// so "Load unpacked" receives a path that survives app restarts (#3109).
///
/// The copy lands in a temporary sibling first and is swapped in, so a
/// failed or interrupted copy never leaves the folder Chrome loads missing
/// or partial: the previous complete copy survives until the new one is
/// ready. A re-stage replaces the folder wholesale, so a previous version's
/// leftover files cannot linger.
fn stage_bundled_extension(source: &Path, base_data_dir: &Path) -> Result<PathBuf, String> {
    // Poisoned only means a previous staging panicked while holding the
    // lock; every run clears the temporary folders first, so continuing is
    // safe and returning an error for later callers would be worse.
    let _staging_guard = STAGING_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let target = base_data_dir.join("chrome-extension");
    let temp = base_data_dir.join(".chrome-extension-staging");
    let backup = base_data_dir.join(".chrome-extension-backup");

    for leftovers in [&temp, &backup] {
        if leftovers.exists() {
            std::fs::remove_dir_all(leftovers)
                .map_err(|error| format!("Could not clear {}: {error}", leftovers.display()))?;
        }
    }

    if let Err(error) = crate::services::skill_service::copy_dir_recursive(source, &temp) {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(format!(
            "Could not copy {} to {}: {error}",
            source.display(),
            temp.display()
        ));
    }

    if target.exists() {
        if let Err(error) = std::fs::rename(&target, &backup) {
            let _ = std::fs::remove_dir_all(&temp);
            return Err(format!(
                "Could not move {} aside to {}: {error}",
                target.display(),
                backup.display()
            ));
        }
    }

    match std::fs::rename(&temp, &target) {
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&backup);
            Ok(target)
        }
        Err(error) => {
            // Roll the previous copy back so Chrome never sees a missing folder.
            if backup.exists() {
                if let Err(rollback) = std::fs::rename(&backup, &target) {
                    log::error!(
                        "Could not restore the staged chrome-extension/ folder: {rollback}"
                    );
                }
            }
            let _ = std::fs::remove_dir_all(&temp);
            Err(format!(
                "Could not activate the staged extension from {} to {}: {error}",
                temp.display(),
                target.display()
            ))
        }
    }
}

fn extension_path_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();

    // Compile-time workspace layout: src-tauri/../chrome-extension
    out.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../chrome-extension"));

    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join("chrome-extension"));
        out.push(cwd.join("../chrome-extension"));
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            out.push(dir.join("chrome-extension"));
            out.push(dir.join("../chrome-extension"));
            out.push(dir.join("../../chrome-extension"));
            out.push(dir.join("../../../chrome-extension"));
        }
    }

    if let Some(resource_dir) = app_resource_dir() {
        out.extend(bundled_resource_candidates(&resource_dir));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn bundled_resource_candidates_cover_the_up_prefix() {
        let resource_dir = Path::new("/tmp/resources");
        let candidates = bundled_resource_candidates(resource_dir);
        assert_eq!(
            candidates[0],
            resource_dir.join("_up_").join("chrome-extension")
        );
        assert_eq!(candidates[1], resource_dir.join("chrome-extension"));
    }

    #[test]
    fn stage_bundled_extension_copies_tree_and_drops_stale_files() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("bundle/chrome-extension");
        write_file(&source.join("manifest.json"), "{\"manifest_version\":3}");
        write_file(&source.join("scripts/content.js"), "console.log(1)");

        let base = temp.path().join("data");
        let staged = stage_bundled_extension(&source, &base).unwrap();
        assert_eq!(staged, base.join("chrome-extension"));
        assert!(staged.join("manifest.json").is_file());
        assert!(staged.join("scripts/content.js").is_file());

        // A stale file from a previous version must not survive a re-stage.
        write_file(&staged.join("scripts/old_leftover.js"), "stale");
        let staged_again = stage_bundled_extension(&source, &base).unwrap();
        assert_eq!(staged, staged_again);
        assert!(staged.join("manifest.json").is_file());
        assert!(staged.join("scripts/content.js").is_file());
        assert!(
            !staged.join("scripts/old_leftover.js").exists(),
            "stale files must be removed on refresh"
        );
    }

    #[test]
    fn a_bundled_candidate_is_staged_into_the_data_dir_and_returned() {
        let temp = tempfile::tempdir().unwrap();
        let resource_dir = temp.path().join("resources");
        let source = resource_dir.join("_up_/chrome-extension");
        write_file(&source.join("manifest.json"), "{\"manifest_version\":3}");
        let base = temp.path().join("data");

        let staged = stable_path_for_candidate(
            &source.canonicalize().unwrap(),
            Some(&resource_dir.canonicalize().unwrap()),
            Some(&base),
        )
        .unwrap();

        // The stable data-dir path — not the mount path of this run — goes
        // to Chrome, and it contains the extension.
        assert_eq!(staged, base.join("chrome-extension"));
        assert!(staged.join("manifest.json").is_file());
    }

    #[test]
    fn a_repo_candidate_is_returned_as_is_without_staging() {
        let temp = tempfile::tempdir().unwrap();
        let resource_dir = temp.path().join("resources");
        std::fs::create_dir_all(&resource_dir).unwrap();
        let repo_folder = temp.path().join("chrome-extension");
        write_file(
            &repo_folder.join("manifest.json"),
            "{\"manifest_version\":3}",
        );
        let base = temp.path().join("data");

        let returned = stable_path_for_candidate(
            &repo_folder.canonicalize().unwrap(),
            Some(&resource_dir.canonicalize().unwrap()),
            Some(&base),
        )
        .unwrap();

        // Dev builds keep using the repo folder directly.
        assert_eq!(returned, repo_folder.canonicalize().unwrap());
        assert!(!base.join("chrome-extension").exists());
    }

    #[test]
    fn a_failed_stage_keeps_the_previous_stable_copy() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("bundle/chrome-extension");
        write_file(&source.join("manifest.json"), "{\"manifest_version\":3}");
        write_file(&source.join("scripts/content.js"), "console.log(1)");
        let base = temp.path().join("data");
        let staged = stage_bundled_extension(&source, &base).unwrap();

        // The bundle source disappears before the next stage: the copy fails.
        std::fs::remove_dir_all(&source).unwrap();
        let error = stage_bundled_extension(&source, &base).unwrap_err();
        assert!(
            error.contains("Could not copy"),
            "unexpected error: {error}"
        );

        // Chrome still loads the previous complete copy, and no staging or
        // backup litter is left behind.
        assert!(staged.join("manifest.json").is_file());
        assert!(staged.join("scripts/content.js").is_file());
        assert!(!base.join(".chrome-extension-staging").exists());
        assert!(!base.join(".chrome-extension-backup").exists());
    }

    #[test]
    fn startup_staging_stages_the_bundled_folder_passed_in() {
        // G2.1 regression: startup staging must work from the directories
        // passed in by setup_app, without the global app handle (which is
        // not stored yet at that point). The old implementation silently
        // returned Ok here and staged nothing.
        let temp = tempfile::tempdir().unwrap();
        let resource_dir = temp.path().join("resources");
        let source = resource_dir.join("_up_/chrome-extension");
        write_file(&source.join("manifest.json"), "{\"manifest_version\":3}");
        write_file(&source.join("popup.html"), "<html></html>");
        let base = temp.path().join("data");

        stage_bundled_extension_at_startup(&resource_dir, &base).unwrap();

        let staged = base.join("chrome-extension");
        assert!(
            staged.join("manifest.json").is_file(),
            "startup must stage the bundled folder into the data dir"
        );
        assert!(staged.join("popup.html").is_file());
    }

    #[test]
    fn startup_staging_is_a_noop_without_a_bundled_folder() {
        // Dev builds carry no bundled resource folder: startup must not
        // create a staged copy or fail.
        let temp = tempfile::tempdir().unwrap();
        let resource_dir = temp.path().join("resources");
        std::fs::create_dir_all(&resource_dir).unwrap();
        let base = temp.path().join("data");

        stage_bundled_extension_at_startup(&resource_dir, &base).unwrap();

        assert!(!base.join("chrome-extension").exists());
    }

    #[test]
    fn overlapping_staging_calls_leave_a_complete_staged_folder() {
        // G2.2: concurrent calls must not delete the temporary folder one
        // another is copying into. Every call runs to completion and the
        // staged folder stays complete with no staging litter.
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("bundle/chrome-extension");
        write_file(&source.join("manifest.json"), "{\"manifest_version\":3}");
        for index in 0..15 {
            write_file(&source.join(format!("files/f{index}.js")), "content");
        }
        let base = temp.path().join("data");

        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    stage_bundled_extension(&source, &base).expect("overlapping stage failed")
                });
            }
        });

        let staged = base.join("chrome-extension");
        assert!(staged.join("manifest.json").is_file());
        for index in 0..15 {
            assert!(
                staged.join(format!("files/f{index}.js")).is_file(),
                "staged folder is missing files/f{index}.js after concurrent staging"
            );
        }
        assert!(!base.join(".chrome-extension-staging").exists());
        assert!(!base.join(".chrome-extension-backup").exists());
    }
}
