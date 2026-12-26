//! Process bootstrap shared by every entry point (#2761).
//!
//! The GUI (`main.rs`), `libragent-cli`, and `libragent-tui` all need the same
//! startup order before they can run: dotenv files, the runtime profile,
//! the data directories, and the backend descriptor namespace. Extracting
//! it keeps the entries one screen long and impossible to drift apart.

use std::path::{Path, PathBuf};

use crate::profile::{self, AppProfile};

/// Per-process WebView user-data dir for a backend that shares the profile
/// with another live backend.
///
/// `None` keeps the **default** WebView profile, which is what the first
/// backend on a profile must do: `webview/<pid>` would be new on every launch,
/// so localStorage, IndexedDB and cookies would start empty on every start
/// (#2858 G1.1).
fn webview_user_data_dir_for(
    data_dir: &Path,
    has_other_backend: bool,
    pid: u32,
) -> Option<PathBuf> {
    has_other_backend.then(|| data_dir.join("webview").join(pid.to_string()))
}

/// Remove `webview/<pid>` dirs whose process is *proven* dead. A directory
/// can only be removed once its owner is provably gone, so the sweep runs at
/// start (#2858, G2.2: an unprovable pid keeps the dir).
fn sweep_dead_webview_dirs_with(
    webview_root: &Path,
    own_pid: u32,
    pid_proven_dead: impl Fn(u32) -> bool,
) -> usize {
    let Ok(entries) = std::fs::read_dir(webview_root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid || !pid_proven_dead(pid) {
            continue;
        }
        if std::fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Isolate this backend's WebView user-data only when another live backend on
/// the same profile already owns the default one (#2858).
///
/// On Linux and macOS there is no per-process WebView data override: setting
/// `XDG_CACHE_HOME` process-wide would also redirect every child process's
/// cache (npx, uv, pip, the browser sidecar) into a throwaway directory, so
/// concurrent WebViews on one profile stay a documented limitation and the
/// second backend says so out loud instead of corrupting silently.
fn isolate_webview_user_data(data_dir: &Path) {
    let webview_root = data_dir.join("webview");
    sweep_dead_webview_dirs_with(
        &webview_root,
        std::process::id(),
        crate::utils::process::pid_is_proven_dead,
    );

    let target_dir = webview_user_data_dir_for(
        data_dir,
        crate::server::backend_descriptor::profile_has_other_backend(),
        std::process::id(),
    );

    let Some(webview_dir) = target_dir else {
        // First backend on the profile: keep the default WebView profile.
        return;
    };

    #[cfg(target_os = "windows")]
    {
        if let Err(error) = std::fs::create_dir_all(&webview_dir) {
            eprintln!(
                "⚠️  Warning: Failed to create WebView user-data dir {}: {error}",
                webview_dir.display()
            );
            return;
        }
        // Leave an explicit override alone (tests and smoke runs set their own).
        if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
            std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &webview_dir);
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = &webview_dir;
        eprintln!(
            "⚠️  Another backend already runs on this profile. WebView cache sharing on this OS is a documented limitation (#2858); the window may need a reload."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_backend_keeps_the_default_webview_profile() {
        let data_dir = Path::new("/data");
        assert_eq!(webview_user_data_dir_for(data_dir, false, 42), None);
    }

    #[test]
    fn second_backend_gets_a_private_webview_dir() {
        let data_dir = Path::new("/data");
        assert_eq!(
            webview_user_data_dir_for(data_dir, true, 42),
            Some(data_dir.join("webview").join("42"))
        );
    }

    #[test]
    fn sweep_removes_only_dead_process_webview_dirs() {
        let root = std::env::temp_dir().join(format!("webview-sweep-{}", std::process::id()));
        let own = root.join("1000");
        let dead = root.join("2000");
        let live = root.join("3000");
        for dir in [&own, &dead, &live] {
            std::fs::create_dir_all(dir).expect("create webview dir");
        }
        std::fs::write(dead.join("Cache"), b"x").expect("write cache file");
        std::fs::write(root.join("not-a-pid"), b"x").expect("write stray file");

        // Proof-of-death predicate: only pid 2000 is proven gone. 3000 is
        // unproven here, exactly like a failed probe, and must survive.
        let removed = sweep_dead_webview_dirs_with(&root, 1000, |pid| pid == 2000);

        assert_eq!(removed, 1);
        assert!(own.exists(), "own dir must survive");
        assert!(!dead.exists(), "dead process dir must be removed");
        assert!(live.exists(), "live or unproven process dir must survive");
        assert!(
            root.join("not-a-pid").exists(),
            "non-pid entry must survive"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn release_candidates_live_only_beside_the_executable() {
        // #3755: release builds resolve dotenv candidates from the executable
        // directory only — a `.env` in the working-directory tree must never
        // be selected. The helper only joins onto `exe_dir`, so every
        // candidate is absolute and directly inside it.
        let exe_dir = std::env::temp_dir().join("libragent-3755-exe");

        let plain = release_env_candidates(&exe_dir, false);
        assert_eq!(plain, vec![exe_dir.join(".env")]);

        let demo = release_env_candidates(&exe_dir, true);
        assert_eq!(demo, vec![exe_dir.join(".env.demo"), exe_dir.join(".env")]);

        for candidate in plain.into_iter().chain(demo) {
            assert!(
                candidate.is_absolute(),
                "candidate must not be CWD-relative: {candidate:?}"
            );
            assert_eq!(candidate.parent(), Some(exe_dir.as_path()));
        }
    }
}

/// True when the arguments or environment ask for the `demo` profile.
fn wants_demo_profile() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--demo") {
        return true;
    }
    if let Some(idx) = args.iter().position(|a| a == "--profile") {
        if args
            .get(idx + 1)
            .is_some_and(|v| v.eq_ignore_ascii_case("demo"))
        {
            return true;
        }
    }
    std::env::var("LIBRAGENT_PROFILE")
        .map(|v| v.eq_ignore_ascii_case("demo"))
        .unwrap_or(false)
}

fn try_load_dotenv(path: &std::path::Path) -> bool {
    match dotenvy::from_path(path) {
        Ok(()) => {
            println!("✅ Loaded env file from: {}", path.display());
            true
        }
        Err(dotenvy::Error::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            eprintln!("⚠️  Warning: Failed to load {}: {e}", path.display());
            false
        }
    }
}

/// Release-build dotenv candidates: files directly inside the executable's
/// own directory (#3755). Release builds never search the working directory
/// or its parents — an untrusted repository's `.env` must not reach the
/// process environment. `demo` also checks `.env.demo` ahead of `.env`.
///
/// Compiled for release builds and for `cargo test` (the unit tests exercise
/// it); a debug development build neither uses nor tests it.
#[cfg(any(not(debug_assertions), test))]
fn release_env_candidates(exe_dir: &Path, demo: bool) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if demo {
        candidates.push(exe_dir.join(".env.demo"));
    }
    candidates.push(exe_dir.join(".env"));
    candidates
}

/// Load dotenv files. Demo prefers `.env.demo`; debug prefers `.env.dev`.
/// Release builds only ever load files from the executable's own directory
/// (#3755); the working-directory tree is a debug-build convenience.
pub fn load_dotenv_files() {
    if wants_demo_profile() {
        #[cfg(debug_assertions)]
        {
            let candidates = [
                std::path::PathBuf::from(".env.demo"),
                std::path::PathBuf::from("../.env.demo"),
            ];
            for path in &candidates {
                if try_load_dotenv(path) {
                    return;
                }
            }
            println!("ℹ️  No .env.demo found (using system environment variables)");
            let _ = dotenvy::dotenv();
            return;
        }

        #[cfg(not(debug_assertions))]
        {
            if let Ok(exe_path) = std::env::current_exe() {
                if let Some(exe_dir) = exe_path.parent() {
                    for path in release_env_candidates(exe_dir, true) {
                        if try_load_dotenv(&path) {
                            return;
                        }
                    }
                }
            }
            println!("ℹ️  No .env.demo found (using system environment variables)");
            return;
        }
    }

    #[cfg(debug_assertions)]
    {
        match dotenvy::from_filename(".env.dev") {
            Ok(path) => println!("✅ Loaded .env.dev file from: {}", path.display()),
            Err(_) => match dotenvy::dotenv() {
                Ok(path) => println!("✅ Loaded .env file from: {}", path.display()),
                Err(dotenvy::Error::Io(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                    println!(
                        "ℹ️  No .env or .env.dev file found (using system environment variables)"
                    );
                }
                Err(e) => {
                    eprintln!("⚠️  Warning: Failed to load .env file: {e}");
                }
            },
        }
    }

    #[cfg(not(debug_assertions))]
    {
        // #3755: release builds load only the `.env` next to the executable.
        // The working directory and its parents are never searched, so an
        // untrusted repository's `.env` cannot reach the process environment.
        let mut loaded = false;
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                for path in release_env_candidates(exe_dir, false) {
                    if try_load_dotenv(&path) {
                        loaded = true;
                        break;
                    }
                }
            }
        }

        if !loaded {
            println!("ℹ️  No .env file found (using system environment variables and defaults)");
        }
    }
}

/// Resolve the runtime profile, create its data directories, initialize the
/// backend descriptor namespace, and return the SQLite URL to open.
///
/// Prints the profile banner lines shared by every entry point.
pub fn prepare_profile_runtime() -> String {
    let profile = profile::resolve_profile();
    println!("📦 App profile: {}", profile.as_str());

    if let Err(err) = profile::maybe_reset_demo_data(profile) {
        eprintln!("❌ {err}");
        std::process::exit(1);
    }

    let db_path = profile::db_path(profile);
    let data_dir = profile::data_dir(profile);

    // Warn-only safety check for the path overrides (#3788): an override
    // outside the user's home or on a group-/world-writable location silently
    // breaks OS-user data isolation. Never blocks startup — bench and E2E
    // overrides keep working. The frontend surfaces these through
    // `get_startup_path_warnings`; the file log gets them once the logger
    // exists (lifecycle/app_setup).
    for warning in profile::startup_override_warnings() {
        eprintln!(
            "⚠️  Unsafe {} override: {} ({})",
            warning.var,
            warning.path,
            warning.reason.label()
        );
    }

    let db_parent = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(&data_dir);
    // Owner-only creation of the DB parent (#3785), then startup permission
    // enforcement: the data root, logs/, backups/ become 0700 and DB/key/
    // backup files 0600, tightening pre-existing permissive layouts from
    // older versions (warn-only, never fatal). Only the directory creation
    // stays fatal; hardening a shared parent such as /tmp warns (#3794
    // G1.1).
    crate::utils::permissions::ensure_db_parent(db_parent)
        .expect("Failed to create database directory");
    crate::utils::permissions::harden_private_state(&data_dir, &db_path);

    // Not a lock: this only tells the server where to publish its own record
    // and where to look for the records of other running backends (#2700).
    // A second app on the same profile starts normally and can find the
    // first one through these records.
    //
    // Runs before the WebView setup because that decision needs to know
    // whether another backend is already up on this profile (#2858 G1.1).
    crate::server::backend_descriptor::init(&db_path);

    // The first backend keeps the default WebView user-data dir; a backend
    // that finds another live one takes a private dir (#2858 G1.1).
    isolate_webview_user_data(&data_dir);

    // Fix this run's agent sticky Chromium profile dir name now, while the
    // check still sees only *other* backends. A later re-evaluation would
    // flip the name mid-run when another backend starts or exits and silently
    // move agent logins (#2858 G2.1).
    crate::browser_sidecar::init_agent_sticky_profile_dir_name();

    let db_url = crate::utils::sqlite::format_sqlite_url(db_path.to_string_lossy().as_ref());

    match profile {
        AppProfile::Demo => {
            println!(
                "ℹ️  Demo profile: data={} db={}",
                data_dir.display(),
                db_path.display()
            );
        }
        AppProfile::Dev => {
            if std::env::var("LIBRAGENT_DB_PATH").is_err() {
                println!(
                    "ℹ️  Dev profile using isolated DB (set LIBRAGENT_DB_PATH to override): {}",
                    db_path.display()
                );
            }
        }
        AppProfile::Prod => {}
    }

    println!("🚀 Starting LibrAgent with SQLite database: {db_url}");
    db_url
}
