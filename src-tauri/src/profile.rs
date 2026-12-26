//! Runtime profile: `prod` | `dev` | `demo`.
//!
//! - **prod** (release default): `…/com.fritzprix.libragent` + `libragent_v2.db`
//! - **dev** (debug default): same data dir + `libragent_v2.dev.db` (backward compatible)
//! - **demo**: isolated `…/com.fritzprix.libragent-demo` + `libragent_v2.demo.db`
//!
//! Override with `LIBRAGENT_PROFILE`, `--profile <name>`, or `--demo`.
//! Paths: `LIBRAGENT_DATA_DIR`, `LIBRAGENT_DB_PATH`.

use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppProfile {
    Prod,
    Dev,
    Demo,
}

impl AppProfile {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Prod => "prod",
            Self::Dev => "dev",
            Self::Demo => "demo",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "prod" | "production" => Some(Self::Prod),
            "dev" | "development" => Some(Self::Dev),
            "demo" => Some(Self::Demo),
            _ => None,
        }
    }
}

/// Resolve active profile from CLI / env / build type.
pub fn resolve_profile() -> AppProfile {
    let args: Vec<String> = env::args().collect();

    if args.iter().any(|a| a == "--demo") {
        return AppProfile::Demo;
    }

    if let Some(idx) = args.iter().position(|a| a == "--profile") {
        if let Some(value) = args.get(idx + 1) {
            if let Some(profile) = AppProfile::parse(value) {
                return profile;
            }
            eprintln!("⚠️  Unknown --profile '{value}' (expected prod|dev|demo); ignoring");
        }
    }

    if let Ok(raw) = env::var("LIBRAGENT_PROFILE") {
        if let Some(profile) = AppProfile::parse(&raw) {
            return profile;
        }
        eprintln!("⚠️  Unknown LIBRAGENT_PROFILE='{raw}' (expected prod|dev|demo); ignoring");
    }

    if cfg!(debug_assertions) {
        AppProfile::Dev
    } else {
        AppProfile::Prod
    }
}

/// Base data directory for sessions, skills, and related state.
pub fn data_dir(profile: AppProfile) -> PathBuf {
    if let Ok(override_dir) = env::var("LIBRAGENT_DATA_DIR") {
        return PathBuf::from(override_dir);
    }

    let home_data = dirs::data_dir().expect("Failed to get system data directory");
    match profile {
        AppProfile::Prod | AppProfile::Dev => home_data.join("com.fritzprix.libragent"),
        AppProfile::Demo => home_data.join("com.fritzprix.libragent-demo"),
    }
}

fn default_db_file_name(profile: AppProfile) -> &'static str {
    match profile {
        AppProfile::Prod => "libragent_v2.db",
        AppProfile::Dev => "libragent_v2.dev.db",
        AppProfile::Demo => "libragent_v2.demo.db",
    }
}

/// SQLite database file path for this profile.
pub fn db_path(profile: AppProfile) -> PathBuf {
    if let Ok(override_path) = env::var("LIBRAGENT_DB_PATH") {
        return PathBuf::from(override_path);
    }
    data_dir(profile).join(default_db_file_name(profile))
}

/// Why an override path is worth warning about (#3788).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideWarningReason {
    /// Not inside the current user's home directory.
    OutsideHome,
    /// Group- or world-writable (Unix `mode & 0o022 != 0`), e.g. `/tmp`.
    SharedWritable,
}

impl OverrideWarningReason {
    /// Human-readable reason for terminal and file-log lines.
    pub fn label(self) -> &'static str {
        match self {
            Self::OutsideHome => "outside your home directory",
            Self::SharedWritable => "group- or world-writable",
        }
    }
}

/// A startup warning about an unsafe `LIBRAGENT_DATA_DIR` / `LIBRAGENT_DB_PATH`
/// override (#3788). Warn-only: startup is never blocked, so isolated bench
/// and E2E instances keep working.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OverrideWarning {
    /// Environment variable that carried the override.
    pub var: &'static str,
    /// Resolved override path.
    pub path: String,
    /// Why the location is unsafe.
    pub reason: OverrideWarningReason,
}

/// Classify one override path against `home`, resolving relative paths
/// against the process working directory (#3796 S1.2).
fn classify_with_home(
    var: &'static str,
    path: &Path,
    home: Option<&Path>,
) -> Option<OverrideWarning> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    classify_with_home_at(var, path, home, &cwd)
}

/// Classify one override path against `home` and `cwd` — the pure core of
/// the #3788 check. Outside-home wins over the mode check: it is the
/// stronger signal and covers the shared folders the issue names (`/tmp`,
/// `/Users/Shared`, `C:\Public\...`).
fn classify_with_home_at(
    var: &'static str,
    path: &Path,
    home: Option<&Path>,
    cwd: &Path,
) -> Option<OverrideWarning> {
    // A relative override is judged where the process runs (#3796 S1.2):
    // resolve it against `cwd` first, so a relative path inside the home
    // directory does not fail the home comparison via an empty parent.
    let absolute = if path.is_relative() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let path = absolute.as_path();
    // A missing target is judged where it will be created: resolve the parent
    // when the path itself does not exist, so a symlinked temp root does not
    // flip the home comparison.
    let resolved = match path.canonicalize() {
        Ok(resolved) => resolved,
        Err(_) => path
            .parent()
            .and_then(|parent| parent.canonicalize().ok())
            .map(|parent| parent.join(path.file_name().unwrap_or_default()))
            .unwrap_or_else(|| path.to_path_buf()),
    };
    if let Some(home) = home {
        let home = home.canonicalize().unwrap_or_else(|_| home.to_path_buf());
        if !resolved.starts_with(&home) {
            return Some(OverrideWarning {
                var,
                path: resolved.display().to_string(),
                reason: OverrideWarningReason::OutsideHome,
            });
        }
    }
    #[cfg(unix)]
    {
        classify_unix_mode(var, &resolved)
    }
    #[cfg(not(unix))]
    {
        // Windows: data isolation comes from the protected DACL (#3785); the
        // outside-home check above carries the shared-location signal.
        None
    }
}

/// Unix mode check: group-/world-writable (`mode & 0o022 != 0`, which also
/// catches the sticky-shared `/tmp` with mode 1777). A missing path is judged
/// by its nearest existing ancestor — the location the app creates inside.
#[cfg(unix)]
fn classify_unix_mode(var: &'static str, resolved: &Path) -> Option<OverrideWarning> {
    use std::os::unix::fs::PermissionsExt;
    let mut candidate = resolved;
    loop {
        let writable = std::fs::metadata(candidate)
            .ok()
            .map(|meta| meta.permissions().mode() & 0o022 != 0);
        match writable {
            Some(true) => {
                return Some(OverrideWarning {
                    var,
                    path: resolved.display().to_string(),
                    reason: OverrideWarningReason::SharedWritable,
                });
            }
            Some(false) => return None,
            None => candidate = candidate.parent()?,
        }
    }
}

/// Classify one override path against the real home directory (#3788).
pub fn classify_override(var: &'static str, path: &Path) -> Option<OverrideWarning> {
    classify_with_home(var, path, dirs::home_dir().as_deref())
}

/// Startup check (#3788): classify the `LIBRAGENT_DATA_DIR` and
/// `LIBRAGENT_DB_PATH` overrides. One warning per unsafe variable; warn-only,
/// never blocks startup.
pub fn startup_override_warnings() -> Vec<OverrideWarning> {
    let mut warnings = Vec::new();
    for var in ["LIBRAGENT_DATA_DIR", "LIBRAGENT_DB_PATH"] {
        let Ok(raw) = env::var(var) else {
            continue;
        };
        if raw.trim().is_empty() {
            continue;
        }
        if let Some(warning) = classify_override(var, Path::new(&raw)) {
            warnings.push(warning);
        }
    }
    warnings
}

fn env_flag_truthy(name: &str) -> bool {
    env::var(name)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Whether demo profile should wipe its data dir before boot (clean slate).
///
/// Default for demo: reset unless `LIBRAGENT_DEMO_PERSIST=1`.
/// Explicit `LIBRAGENT_DEMO_RESET=1` always resets.
pub fn should_reset_demo(profile: AppProfile) -> bool {
    if profile != AppProfile::Demo {
        return false;
    }
    if env_flag_truthy("LIBRAGENT_DEMO_RESET") {
        return true;
    }
    if env_flag_truthy("LIBRAGENT_DEMO_PERSIST") {
        return false;
    }
    // Fresh demo by default
    true
}

/// Wipe demo data directory when requested. No-op for other profiles.
pub fn maybe_reset_demo_data(profile: AppProfile) -> Result<(), String> {
    if !should_reset_demo(profile) {
        return Ok(());
    }
    let dir = data_dir(profile);
    if dir.exists() {
        fs::remove_dir_all(&dir)
            .map_err(|e| format!("Failed to reset demo data dir {}: {e}", dir.display()))?;
        println!("🧹 Demo profile: reset data dir {}", dir.display());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_profile_names() {
        assert_eq!(AppProfile::parse("demo"), Some(AppProfile::Demo));
        assert_eq!(AppProfile::parse("DEV"), Some(AppProfile::Dev));
        assert_eq!(AppProfile::parse("production"), Some(AppProfile::Prod));
        assert_eq!(AppProfile::parse("nope"), None);
    }

    fn warning_for(var: &'static str, path: &Path, home: &Path) -> Option<OverrideWarning> {
        classify_with_home(var, path, Some(home))
    }

    #[test]
    fn override_inside_private_home_is_safe() {
        let dir = tempfile::tempdir().unwrap();
        // tempfile 3.27 creates tempdirs 0777 & ~umask, so pin the mode
        // explicitly to model a private home regardless of umask.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let data_dir = dir.path().join("private-data");
        assert_eq!(
            warning_for("LIBRAGENT_DATA_DIR", &data_dir, dir.path()),
            None,
            "a private subdirectory of the home directory needs no warning"
        );
    }

    #[test]
    fn override_outside_home_warns() {
        let home = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let warning = warning_for(
            "LIBRAGENT_DATA_DIR",
            &other.path().join("shared"),
            home.path(),
        )
        .expect("outside-home override must warn");
        assert_eq!(warning.var, "LIBRAGENT_DATA_DIR");
        assert_eq!(warning.reason, OverrideWarningReason::OutsideHome);
    }

    #[cfg(unix)]
    #[test]
    fn world_writable_directory_warns() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        let warning = warning_for(
            "LIBRAGENT_DB_PATH",
            &dir.path().join("db.sqlite"),
            dir.path(),
        )
        .expect("world-writable override must warn");
        assert_eq!(warning.reason, OverrideWarningReason::SharedWritable);
    }

    #[test]
    fn relative_override_inside_home_cwd_is_safe() {
        // #3796 S1.2: a relative override is judged where the process runs.
        // Resolved against a cwd inside the home directory it must not be a
        // false outside-home warning.
        let home = tempfile::tempdir().unwrap();
        let cwd = home.path().join("cwd");
        std::fs::create_dir(&cwd).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cwd, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let warning = classify_with_home_at(
            "LIBRAGENT_DATA_DIR",
            Path::new("my-data"),
            Some(home.path()),
            &cwd,
        );
        assert_eq!(
            warning, None,
            "relative override inside the home cwd must be safe: {warning:?}"
        );
    }

    #[test]
    fn relative_override_outside_home_warns() {
        // #3796 S1.2: the same resolution must still warn when the cwd sits
        // outside the home directory.
        let home = tempfile::tempdir().unwrap();
        let warning = classify_with_home_at(
            "LIBRAGENT_DB_PATH",
            Path::new("tmp-data"),
            Some(home.path()),
            Path::new("/"),
        )
        .expect("relative override outside home must warn");
        assert_eq!(warning.reason, OverrideWarningReason::OutsideHome);
    }

    #[test]
    fn unset_overrides_emit_no_warning() {
        let saved = (
            env::var_os("LIBRAGENT_DATA_DIR"),
            env::var_os("LIBRAGENT_DB_PATH"),
        );
        env::remove_var("LIBRAGENT_DATA_DIR");
        env::remove_var("LIBRAGENT_DB_PATH");
        let warnings = startup_override_warnings();
        match saved.0 {
            Some(value) => env::set_var("LIBRAGENT_DATA_DIR", value),
            None => env::remove_var("LIBRAGENT_DATA_DIR"),
        }
        match saved.1 {
            Some(value) => env::set_var("LIBRAGENT_DB_PATH", value),
            None => env::remove_var("LIBRAGENT_DB_PATH"),
        }
        assert!(
            warnings.is_empty(),
            "no override must not warn: {warnings:?}"
        );
    }
}
