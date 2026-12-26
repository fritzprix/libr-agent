//! Owner-only filesystem permissions for the app's private state (#3785).
//!
//! Promoted from `mcp/secret_fallback/private_file.rs` so the data directory,
//! DB/backup/key files, and per-user `/tmp` fallbacks all share one permission
//! helper: Unix `0700` dirs / `0600` files, Windows protected current-user
//! DACL. OS-user separation must not rely on inherited home-directory
//! permissions.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Create `path` (and parents) readable, writable, and traversable by the
/// current user only (Unix `0700`; Windows protected current-user DACL),
/// tightening a pre-existing directory as well.
pub fn ensure_private_dir(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path)
        .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
    harden_dir(path)
}

/// Create the database parent directory and harden it owner-only (#3785).
///
/// Splits the fatal from the best-effort part (#3794 G1.1): a creation
/// failure is returned so the caller can treat it as fatal (the DB cannot
/// open without its directory), while a hardening failure is logged and
/// swallowed — `LIBRAGENT_DB_PATH` may point inside a shared, root-owned
/// directory such as `/tmp`, and a stubborn filesystem must not brick
/// startup.
pub fn ensure_db_parent(db_parent: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(db_parent)?;
    if let Err(e) = harden_dir(db_parent) {
        log::warn!(
            "Failed to set owner-only permissions on database directory {}: {e}",
            db_parent.display()
        );
    }
    Ok(())
}

/// Create `path` readable and writable by the current user only (Unix `0600`;
/// on Windows a protected ACL that grants the current user's SID), then write
/// `bytes`.
pub fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Failed to create {}: {e}", path.display()))?;
    #[cfg(windows)]
    restrict_to_current_user(path, false)?;
    file.write_all(bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

/// Tighten an existing file to owner-only (Unix `0600`; Windows protected
/// current-user DACL). A missing file is not an error.
pub fn harden_existing_file(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return Ok(());
    }
    harden_file(path)
}

/// Tighten the app's private state at startup (#3785): the data root, `logs/`,
/// and `backups/` are created if missing and made owner-only (`0700`; Windows
/// protected DACL), and DB-family, key, and backup files are made `0600`.
/// Pre-existing permissive layouts from older versions are tightened in place.
/// Failures are logged, never fatal: a stubborn filesystem must not brick
/// startup.
///
/// - `data_dir`: the profile data root (`profile::data_dir`).
/// - `db_path`: the profile database file (`profile::db_path`). Every regular
///   file directly under the data root is tightened (DB family, key files,
///   sidecars); under the DB parent, names containing ".db" are tightened too
///   (`-wal`/`-shm`, `.bak`, `.incompatible`, `.backend.lock`, and the dev/demo
///   profile databases that share the data dir); every file under the backups
///   directories is tightened.
pub fn harden_private_state(data_dir: &Path, db_path: &Path) {
    let db_parent = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(data_dir);
    let data_backups = data_dir.join("backups");
    let db_backups = db_parent.join("backups");

    let mut dirs = vec![
        data_dir.to_path_buf(),
        data_dir.join("logs"),
        data_backups.clone(),
    ];
    if db_backups != data_backups {
        dirs.push(db_backups.clone());
    }
    for dir in &dirs {
        if let Err(e) = ensure_private_dir(dir) {
            log::warn!("Failed to harden directory {}: {e}", dir.display());
        }
    }

    let mut files = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(data_dir) {
        files.extend(
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_file()),
        );
    }
    if let Ok(entries) = std::fs::read_dir(db_parent) {
        files.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.contains(".db"))
        }));
    }
    for backups in [data_backups, db_backups] {
        if let Ok(entries) = std::fs::read_dir(&backups) {
            files.extend(
                entries
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file()),
            );
        }
    }
    for file in &files {
        if let Err(e) = harden_existing_file(file) {
            log::warn!("Failed to harden file {}: {e}", file.display());
        }
    }

    log::debug!(
        "🔒 Private state hardened: {} directory target(s), {} file(s)",
        dirs.len(),
        files.len()
    );
}

/// Current OS user identity used to scope shared-directory names: the numeric
/// uid on Unix, the `USERNAME` environment value on Windows.
#[cfg(unix)]
pub fn current_user_name() -> String {
    unsafe { libc::getuid() }.to_string()
}

/// Current OS user identity used to scope shared-directory names: the numeric
/// uid on Unix, the `USERNAME` environment value on Windows.
#[cfg(windows)]
pub fn current_user_name() -> String {
    std::env::var("USERNAME").unwrap_or_else(|_| "user".to_string())
}

/// Per-user scope for a fixed-name app directory under the system temp root.
///
/// `std::env::temp_dir()` is shared across OS users on Linux, so a fixed app
/// name there collides and leaks state between users (#3785). Prefers
/// `$XDG_RUNTIME_DIR` (per-user, `0700`) when it exists, otherwise suffixes
/// the app name with the current user. The caller creates the result with
/// `ensure_private_dir`.
pub fn user_scoped_temp_root(app_dir_name: &str) -> PathBuf {
    #[cfg(unix)]
    {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            let runtime = PathBuf::from(runtime_dir);
            if runtime.is_dir() {
                return runtime.join(format!("{app_dir_name}-{}", current_user_name()));
            }
        }
    }
    std::env::temp_dir().join(format!("{app_dir_name}-{}", current_user_name()))
}

#[cfg(unix)]
fn harden_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("Failed to set 0700 on {}: {e}", path.display()))
}

#[cfg(unix)]
fn harden_file(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("Failed to set 0600 on {}: {e}", path.display()))
}

#[cfg(not(unix))]
fn harden_dir(path: &Path) -> Result<(), String> {
    restrict_to_current_user(path, true)
}

#[cfg(not(unix))]
fn harden_file(path: &Path) -> Result<(), String> {
    restrict_to_current_user(path, false)
}

/// Build the SDDL for the owner-only protected DACL (#3785): full access for
/// the given SID, protected (no inheritance from the parent). Directories
/// also carry the object/container-inheritance flags (`OICI`) so children
/// created later — SQLite `-wal`/`-shm`, new logs, new backups — inherit the
/// same owner-only ACE (#3794 G1.2). The owner alias (`OW`) is not used:
/// under an elevated token the owner is Administrators, and a later
/// non-elevated run would lose access to the key.
#[cfg_attr(not(windows), allow(dead_code))]
fn private_dacl_sddl(sid: &str, for_dir: bool) -> String {
    format!("D:P(A;{};FA;;;{sid})", if for_dir { "OICI" } else { "" })
}

/// The current process user's SID in string form (for example `S-1-5-21-...`).
#[cfg(windows)]
fn current_user_sid() -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let os_error = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
    // SAFETY: the token handle is closed once on every path after it is opened. The
    // TOKEN_USER buffer is u64-aligned and as large as GetTokenInformation asked for, and
    // the SID string allocated by ConvertSidToStringSidW is read up to its NUL and freed
    // once with LocalFree.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(os_error("Failed to open the process token"));
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let read = GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        let read_error = os_error("Failed to read the process user");
        CloseHandle(token);
        if read == 0 {
            return Err(read_error);
        }
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid_string: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut sid_string) == 0 {
            return Err(os_error("Failed to format the process user SID"));
        }
        let len = (0..).take_while(|&i| *sid_string.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_string, len));
        LocalFree(sid_string.cast());
        Ok(sid)
    }
}

#[cfg(windows)]
fn restrict_to_current_user(path: &Path, for_dir: bool) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        SetFileSecurityW, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR,
    };

    // Protected DACL with the inheritance rules documented on
    // `private_dacl_sddl` (#3794 G1.2).
    let sddl: Vec<u16> = private_dacl_sddl(&current_user_sid()?, for_dir)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: both strings are NUL-terminated UTF-16 buffers that outlive the calls, and
    // the descriptor allocated by the first call is freed once with LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(format!(
                "Failed to build the private-path ACL: {}",
                std::io::Error::last_os_error()
            ));
        }
        let applied = SetFileSecurityW(
            wide_path.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        );
        let error = std::io::Error::last_os_error();
        LocalFree(descriptor);
        if applied == 0 {
            return Err(format!(
                "Failed to restrict {} to the current user: {error}",
                path.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_creates_and_tightens() {
        let temp = tempfile::tempdir().unwrap();
        let existing = temp.path().join("existing");
        std::fs::create_dir(&existing).unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&existing).unwrap();
        assert_eq!(mode_of(&existing), 0o700);

        let nested = temp.path().join("a/b/c");
        ensure_private_dir(&nested).unwrap();
        assert_eq!(mode_of(&nested), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn harden_existing_file_tightens_and_tolerates_missing() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("private.bin");
        std::fs::write(&file, b"x").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        harden_existing_file(&file).unwrap();
        assert_eq!(mode_of(&file), 0o600);
        harden_existing_file(&temp.path().join("missing.bin")).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn harden_private_state_tightens_permissive_layout() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        let backups = data_dir.join("backups");
        let logs = data_dir.join("logs");
        std::fs::create_dir_all(&backups).unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        for dir in [&data_dir, &backups, &logs] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o775)).unwrap();
        }
        let db = data_dir.join("libragent_v2.db");
        let permissive_files = vec![
            db.clone(),
            data_dir.join("libragent_v2.db-wal"),
            data_dir.join("libragent_v2.db-shm"),
            data_dir.join("libragent_v2.db.backend.lock"),
            data_dir.join("libragent_v2.dev.db"),
            data_dir.join("p2p_device_key"),
            data_dir.join("mcp-secrets.key"),
            backups.join("libragent_v2.db.bak-20260101"),
        ];
        for file in &permissive_files {
            std::fs::write(file, b"data").unwrap();
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        harden_private_state(&data_dir, &db);

        assert_eq!(mode_of(&data_dir), 0o700);
        assert_eq!(mode_of(&backups), 0o700);
        assert_eq!(mode_of(&logs), 0o700);
        for file in &permissive_files {
            assert_eq!(mode_of(file), 0o600, "{}", file.display());
        }
    }

    #[cfg(unix)]
    #[test]
    fn harden_private_state_creates_missing_subdirectories() {
        let temp = tempfile::tempdir().unwrap();
        let data_dir = temp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let db = data_dir.join("libragent_v2.db");
        std::fs::write(&db, b"data").unwrap();

        harden_private_state(&data_dir, &db);

        assert_eq!(mode_of(&data_dir.join("backups")), 0o700);
        assert_eq!(mode_of(&data_dir.join("logs")), 0o700);
        assert_eq!(mode_of(&db), 0o600);
    }

    #[test]
    fn user_scoped_temp_root_is_per_user_suffixed() {
        let root = user_scoped_temp_root("com.fritzprix.libragent");
        let suffix = format!("com.fritzprix.libragent-{}", current_user_name());
        assert!(
            root.ends_with(&suffix),
            "unexpected root: {}",
            root.display()
        );
        assert_ne!(root, std::env::temp_dir().join("com.fritzprix.libragent"));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_db_parent_survives_unhardened_parent() {
        // #3794 G1.1: a DB parent we cannot chmod (root-owned `/etc` for a
        // non-root test runner, e.g. `LIBRAGENT_DB_PATH=/tmp/...` where the
        // parent is `/tmp`) must warn instead of panicking. Under root the
        // chmod succeeds; the no-panic contract holds either way.
        let result = ensure_db_parent(Path::new("/etc"));
        assert!(
            result.is_ok(),
            "only creation failure is fatal: {:?}",
            result.err()
        );
    }

    #[test]
    fn ensure_db_parent_reports_creation_failure() {
        // The fatal half of the split (#3794 G1.1): a parent that cannot be
        // created is returned to the caller, never swallowed.
        let temp = tempfile::tempdir().unwrap();
        let blocker = temp.path().join("a-file");
        std::fs::write(&blocker, b"x").unwrap();
        assert!(ensure_db_parent(&blocker.join("sub")).is_err());
    }

    #[test]
    fn private_dacl_sddl_marks_directories_inheritable() {
        // #3794 G1.2: directories carry OICI so newly created children
        // (SQLite -wal/-shm, logs, backups) inherit the owner-only ACE;
        // files carry no inheritance flags.
        assert_eq!(
            private_dacl_sddl("S-1-5-21-TEST", false),
            "D:P(A;;FA;;;S-1-5-21-TEST)"
        );
        assert_eq!(
            private_dacl_sddl("S-1-5-21-TEST", true),
            "D:P(A;OICI;FA;;;S-1-5-21-TEST)"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_private_helpers_apply_dacl_without_error() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("private-dir");
        ensure_private_dir(&dir).unwrap();
        let file = dir.join("private.bin");
        write_private_file(&file, b"secret").unwrap();
        harden_existing_file(&file).unwrap();
        assert!(file.is_file());
    }
}
