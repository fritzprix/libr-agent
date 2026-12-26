//! Session API key (issue #2348, default authentication #3786): key format, hashing, the
//! `Bearer` check and startup key capture.
//!
//! Authentication is on by default: an injected key (`LIBRAGENT_SESSION_API_KEY` /
//! `LIBRAGENT_SESSION_API_KEY_FILE`) wins; otherwise a per-user key persisted in the
//! profile data directory is loaded, or created on first start (#3786). Anything wrong
//! with the key fails closed: every request is rejected. Keys issued through the pairing
//! flow are checked as before. Issuing, listing, revoking and approving keys (and any key
//! scope) wait on owner decisions in #2348.

use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use warp::http::{header, HeaderMap};
use warp::reject::Reject;
use warp::{Filter, Rejection};

/// Environment variable a launcher (for example the bench) uses to inject the key.
pub const ENV_VAR: &str = "LIBRAGENT_SESSION_API_KEY";
/// Alternative to [`ENV_VAR`]: path of a private file holding the key. The file is read and
/// deleted at startup. Unlike the environment block, a file leaves no copy of the key in
/// `/proc/<pid>/environ` for same-user processes to read.
pub const ENV_FILE_VAR: &str = "LIBRAGENT_SESSION_API_KEY_FILE";
/// Prefix so secret scanners can recognise a leaked key.
pub const KEY_PREFIX: &str = "libr_";

const KEY_BYTES: usize = 32;
/// Base62 characters needed for 256 bits (62^43 > 2^256).
const KEY_CHARS: usize = 43;
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

pub(crate) type KeyHash = [u8; 32];

/// What startup found about an injected key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyState {
    /// SHA-256 of the key. Only the hash is kept.
    Key(KeyHash),
    /// A key was injected but cannot be used (blank, unreadable, exposed): reject everything
    /// instead of silently serving the API without authentication.
    DenyAll,
}

static ENV_KEY_STATE: OnceLock<KeyState> = OnceLock::new();

/// Set when the key came from the environment ([`ENV_VAR`] / [`ENV_FILE_VAR`]) rather than
/// the persisted local key file. An injected key does not survive a process restart (only
/// its hash is kept and the variables are removed), so callers holding it would lose
/// access; the local key file does survive.
static ENV_INJECTED: OnceLock<bool> = OnceLock::new();

/// Rejection for a missing or wrong key.
#[derive(Debug)]
pub struct Unauthorized {
    /// A token was sent but is not accepted (RFC 6750 `invalid_token`).
    invalid_token: bool,
}

impl Unauthorized {
    /// Value of the `WWW-Authenticate` response header.
    pub fn www_authenticate(&self) -> &'static str {
        if self.invalid_token {
            "Bearer error=\"invalid_token\""
        } else {
            "Bearer"
        }
    }
}

impl Reject for Unauthorized {}

fn base62_encode_fixed(bytes: &[u8]) -> String {
    let mut digits = Vec::with_capacity(KEY_CHARS);
    let mut number = bytes.to_vec();
    while number.iter().any(|byte| *byte != 0) {
        let mut remainder = 0u32;
        for byte in number.iter_mut() {
            let current = (remainder << 8) | u32::from(*byte);
            *byte = (current / 62) as u8;
            remainder = current % 62;
        }
        digits.push(BASE62[remainder as usize]);
    }
    while digits.len() < KEY_CHARS {
        digits.push(BASE62[0]);
    }
    digits.reverse();
    String::from_utf8(digits).expect("base62 digits are ASCII")
}

/// `libr_` followed by 32 random bytes in base62 (43 characters).
pub fn generate_key() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; KEY_BYTES];
    getrandom::getrandom(&mut bytes)?;
    Ok(format!("{KEY_PREFIX}{}", base62_encode_fixed(&bytes)))
}

/// Keys are stored and compared by hash only.
pub fn hash_key(key: &str) -> KeyHash {
    Sha256::digest(key.as_bytes()).into()
}

pub(crate) fn hashes_equal(a: &KeyHash, b: &KeyHash) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn looks_like_generated_key(key: &str) -> bool {
    key.strip_prefix(KEY_PREFIX)
        .is_some_and(|body| body.len() == KEY_CHARS && body.bytes().all(|b| BASE62.contains(&b)))
}

/// Value of an RFC 6750 `Authorization: Bearer <token>` header.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// `Ok` when no key is configured anywhere, or when the request carries an accepted key
/// (either injected via environment or issued via agent pairing).
fn check_bearer<A>(
    headers: &HeaderMap,
    expected_env: Option<KeyState>,
    has_issued_keys: bool,
    accept_issued_key: A,
) -> Result<(), Unauthorized>
where
    A: Fn(&str) -> bool,
{
    let token = bearer_token(headers);
    let invalid_token = token.is_some();

    // If an environment key is in DenyAll mode, fail closed immediately.
    if matches!(expected_env, Some(KeyState::DenyAll)) {
        return Err(Unauthorized { invalid_token });
    }

    let any_key_configured = expected_env.is_some() || has_issued_keys;
    if !any_key_configured {
        return Ok(());
    }

    if let Some(token) = token {
        // 1. Check against environment injected key
        if let Some(KeyState::Key(expected_hash)) = expected_env {
            if hashes_equal(&hash_key(token), &expected_hash) {
                return Ok(());
            }
        }
        // 2. Check against issued pairing keys
        if accept_issued_key(token) {
            return Ok(());
        }

        // Token was sent, but matched neither
        return Err(Unauthorized {
            invalid_token: true,
        });
    }

    // No token provided, but at least one key is configured: reject.
    Err(Unauthorized {
        invalid_token: false,
    })
}

/// Reads and deletes the key file. A file that group or others can access is refused (and
/// still deleted): the key in it must be treated as exposed.
fn read_and_delete_key_file(path: &Path) -> io::Result<String> {
    let result = read_private_file(path);
    let _ = std::fs::remove_file(path);
    result
}

fn read_private_file(path: &Path) -> io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "key file must not be accessible by group or others (use mode 0600)",
            ));
        }
    }
    std::fs::read_to_string(path)
}

/// Name of the persisted per-user Session API key file in the profile data directory
/// (#3786). Created owner-only on first start; every later start reuses it.
pub const LOCAL_KEY_FILE: &str = "session_api_key";

/// Path of the persisted local key file for the active profile. Honours the
/// `LIBRAGENT_DATA_DIR` override, so isolated instances (bench, nested dev) get their own
/// key like every other piece of profile state.
pub fn local_key_file_path() -> PathBuf {
    crate::profile::data_dir(crate::profile::resolve_profile()).join(LOCAL_KEY_FILE)
}

/// Loads the local key, creating and persisting it on first start (#3786).
///
/// The file is owner-only (Unix `0600` upfront, Windows protected current-user DACL) via
/// the shared permission helper (#3785), so another OS user on a shared machine cannot
/// read the key and ride the loopback API.
pub fn load_or_create_local_key() -> Result<String, String> {
    load_or_create_local_key_at(&local_key_file_path())
}

/// Loads or creates the local key at `path` (the testable seam). A corrupt or malformed
/// file is replaced; a file that cannot be safely read (exposed mode, IO error) fails
/// closed so a broken file cannot silently reopen the API.
fn load_or_create_local_key_at(path: &Path) -> Result<String, String> {
    match read_private_file(path) {
        Ok(contents) => {
            let key = contents.trim();
            if looks_like_generated_key(key) {
                return Ok(key.to_string());
            }
            // Corrupted or hand-mangled: fall through and replace it.
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.to_string()),
        Err(_) => {}
    }
    if let Some(parent) = path.parent() {
        // Owner-only creation through the shared helper (#3786 G1.2): the
        // data dir is private state, so a plain create_dir_all is not enough
        // when the profile override points at a fresh location.
        crate::utils::permissions::ensure_private_dir(parent)?;
    }
    let key = generate_key().map_err(|e| format!("Failed to generate a Session API key: {e}"))?;
    // Replace a corrupt file: remove it, then create owner-only. If another process
    // recreated the file in the meantime, adopt its key instead of failing.
    let _ = std::fs::remove_file(path);
    match crate::utils::permissions::write_private_file(path, key.as_bytes()) {
        Ok(()) => Ok(key),
        Err(error) => match read_private_file(path) {
            Ok(contents) if looks_like_generated_key(contents.trim()) => {
                Ok(contents.trim().to_string())
            }
            _ => Err(error),
        },
    }
}

/// The persisted local key for client processes (TUI) that must present the same Bearer
/// token the backend expects. `None` when the file is missing or unusable; the backend
/// then answers 401 and the client reports it.
pub fn read_local_key() -> Option<String> {
    read_private_file(&local_key_file_path())
        .ok()
        .map(|contents| contents.trim().to_string())
        .filter(|key| looks_like_generated_key(key))
}

/// Decides the key state from what the environment held. The second value is a message for
/// the operator, if anything about the key needs attention.
fn resolve_env_key(
    key: Option<&str>,
    file_contents: Option<io::Result<String>>,
) -> Option<(KeyState, Option<String>)> {
    let (source, value) = match (file_contents, key) {
        (Some(Err(error)), _) => {
            return Some((
                KeyState::DenyAll,
                Some(format!("{ENV_FILE_VAR} could not be used ({error})")),
            ));
        }
        (Some(Ok(contents)), _) => (ENV_FILE_VAR, contents),
        (None, Some(key)) => (ENV_VAR, key.to_string()),
        (None, None) => return None,
    };
    let value = value.trim();
    if value.is_empty() {
        return Some((
            KeyState::DenyAll,
            Some(format!("{source} is set but empty")),
        ));
    }
    let note = (!looks_like_generated_key(value)).then(|| {
        format!(
            "the key from {source} is not a generated key ({KEY_PREFIX} + {KEY_CHARS} characters)"
        )
    });
    Some((KeyState::Key(hash_key(value)), note))
}

/// Reads the injected key, keeps only its hash and removes both variables from the process
/// environment so no child process (shells, MCP servers, `docker`) inherits them.
///
/// Call it first in `main`, while the process is still single-threaded. Removing a variable
/// stops inheritance; it does not stop same-user processes reading the original environment
/// block (`/proc/<pid>/environ` on Linux), which is why [`ENV_FILE_VAR`] exists.
///
/// The persisted local key is deliberately NOT resolved here (#3786 G1.2):
/// `main` runs this before the `--browser-sidecar` exit and the dev `.env`
/// / profile overrides. [`ensure_local_key`] establishes the default-deny
/// state once the profile is resolved.
pub fn capture_env_key() {
    let key = std::env::var_os(ENV_VAR).map(|value| value.to_string_lossy().into_owned());
    let file = std::env::var_os(ENV_FILE_VAR).map(PathBuf::from);
    std::env::remove_var(ENV_VAR);
    std::env::remove_var(ENV_FILE_VAR);

    let file_contents = file.map(|path| read_and_delete_key_file(&path));
    let Some((state, note)) = resolve_env_key(key.as_deref(), file_contents) else {
        // No key was injected. Default-deny (#3786) is established later by
        // `ensure_local_key()` (#3786 G1.2): this function runs before the
        // `--browser-sidecar` early exit and before the dev `.env` / profile
        // overrides are loaded, so resolving the persisted key file here
        // could touch the wrong data dir — or create one for a process that
        // never serves the API. The state stays unset until the server
        // initializes, which happens before the listener binds.
        return;
    };
    let _ = ENV_INJECTED.set(true);
    match (&state, note) {
        (KeyState::DenyAll, Some(note)) => {
            eprintln!("Session API key: {note}; every Session API request will be rejected");
        }
        (_, Some(note)) => eprintln!("Session API key: warning: {note}"),
        _ => {}
    }
    let _ = ENV_KEY_STATE.set(state);
}

/// Establishes the default-deny state from the persisted local key after the
/// profile is resolved (#3786 G1.2).
///
/// [`capture_env_key`] runs too early to resolve the key file: before the
/// `--browser-sidecar` early exit, before the dev `.env` overrides, and
/// before `bootstrap::prepare_profile_runtime`. `server::init` calls this
/// once the profile is resolved and before the listener binds: it creates
/// the owner-only key file on first start, reuses it later, and fails closed
/// to [`KeyState::DenyAll`] when the file cannot be used. A no-op when an
/// injected key already resolved the state.
pub fn ensure_local_key() {
    if ENV_KEY_STATE.get().is_some() {
        return;
    }
    match load_or_create_local_key() {
        Ok(local_key) => {
            let _ = ENV_KEY_STATE.set(KeyState::Key(hash_key(&local_key)));
        }
        Err(note) => {
            eprintln!("Session API key: local key file could not be used ({note}); every Session API request will be rejected");
            let _ = ENV_KEY_STATE.set(KeyState::DenyAll);
        }
    }
}

/// True when the key came from the environment rather than the persisted local key file.
/// An injected key does not survive a restart (only its hash is kept and the variables are
/// removed at capture), so a caller holding it would get 401 after one. The local key file
/// survives and the restarted backend keeps accepting the same requests.
pub fn is_env_injected() -> bool {
    ENV_INJECTED.get().copied().unwrap_or(false)
}

fn guard<H, A>(
    expected: Option<KeyState>,
    has_issued_keys: H,
    accept_issued_key: A,
) -> impl Filter<Extract = (), Error = Rejection> + Clone
where
    H: Fn() -> Result<bool, String> + Clone + Send + Sync + 'static,
    A: Fn(&str) -> bool + Clone + Send + Sync + 'static,
{
    warp::header::headers_cloned()
        .and_then(move |headers: HeaderMap| {
            let has_issued_keys = has_issued_keys.clone();
            let accept_issued_key = accept_issued_key.clone();
            async move {
                let issued_result = has_issued_keys();
                // Fail-closed if issued keys file failed to load:
                // Requests requiring authentication or verification must be rejected,
                // but an operator with a valid env-injected key is still permitted.
                if issued_result.is_err() {
                    let token = bearer_token(&headers);
                    if let (Some(token), Some(KeyState::Key(expected_hash))) = (token, expected) {
                        if hashes_equal(&hash_key(token), &expected_hash) {
                            return Ok(());
                        }
                    }
                    return Err(warp::reject::custom(Unauthorized {
                        invalid_token: token.is_some(),
                    }));
                }
                let has_issued = issued_result.unwrap_or(false);
                check_bearer(&headers, expected, has_issued, accept_issued_key)
                    .map_err(warp::reject::custom)
            }
        })
        .untuple_one()
}

/// Requires a matching Bearer token while an injected or issued key exists. Without a key,
/// every request passes. The key is never given to containers.
pub fn api_key_guard() -> impl Filter<Extract = (), Error = Rejection> + Clone {
    guard(
        ENV_KEY_STATE.get().copied(),
        super::pairing::has_any_active_issued_key,
        super::pairing::is_token_accepted_by_issued_keys,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::access_guard::handle_rejection;
    use std::env;
    use warp::http::HeaderValue;

    fn headers(authorization: Option<&str>) -> HeaderMap {
        let mut map = HeaderMap::new();
        if let Some(value) = authorization {
            map.insert(header::AUTHORIZATION, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn key_state(key: &str) -> Option<KeyState> {
        Some(KeyState::Key(hash_key(key)))
    }

    fn check_bearer_env_only(
        headers: &HeaderMap,
        expected: Option<KeyState>,
    ) -> Result<(), Unauthorized> {
        check_bearer(headers, expected, false, |_| false)
    }

    fn guard_env_only(
        expected: Option<KeyState>,
    ) -> impl Filter<Extract = (), Error = Rejection> + Clone {
        guard(expected, || Ok(false), |_| false)
    }

    #[test]
    fn generated_keys_have_the_documented_format() {
        let key = generate_key().unwrap();
        let body = key.strip_prefix(KEY_PREFIX).expect("prefix");
        assert_eq!(body.len(), KEY_CHARS);
        assert!(body.bytes().all(|byte| BASE62.contains(&byte)));
        assert!(looks_like_generated_key(&key));
        assert_ne!(key, generate_key().unwrap());
        assert!(!looks_like_generated_key("libr_short"));
        assert!(!looks_like_generated_key("secret"));
    }

    #[test]
    fn base62_is_fixed_width_and_big_endian() {
        assert_eq!(base62_encode_fixed(&[0u8; 32]), "0".repeat(KEY_CHARS));
        let mut one = [0u8; 32];
        one[31] = 1;
        assert_eq!(
            base62_encode_fixed(&one),
            format!("{}1", "0".repeat(KEY_CHARS - 1))
        );
        let mut sixty_two = [0u8; 32];
        sixty_two[31] = 62;
        assert_eq!(
            base62_encode_fixed(&sixty_two),
            format!("{}10", "0".repeat(KEY_CHARS - 2))
        );
        let max = base62_encode_fixed(&[0xFF; 32]);
        assert_eq!(max.len(), KEY_CHARS);
        assert!(max.bytes().all(|byte| BASE62.contains(&byte)));
    }

    #[test]
    fn no_injected_key_allows_every_request() {
        assert!(check_bearer_env_only(&headers(None), None).is_ok());
        assert!(check_bearer_env_only(&headers(Some("Bearer anything")), None).is_ok());
    }

    #[test]
    fn injected_key_needs_the_matching_bearer_token() {
        let expected = key_state("libr_secret");
        for ok in [
            "Bearer libr_secret",
            "bearer libr_secret",
            "BEARER libr_secret",
        ] {
            assert!(
                check_bearer_env_only(&headers(Some(ok)), expected).is_ok(),
                "{ok}"
            );
        }
        for bad in [
            None,
            Some("Bearer wrong"),
            Some("Bearer"),
            Some("Bearer "),
            Some("Basic libr_secret"),
            Some("libr_secret"),
        ] {
            assert!(
                check_bearer_env_only(&headers(bad), expected).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn deny_all_rejects_even_a_well_formed_token() {
        for authorization in [None, Some("Bearer libr_secret"), Some("Bearer ")] {
            assert!(
                check_bearer_env_only(&headers(authorization), Some(KeyState::DenyAll)).is_err(),
                "{authorization:?}"
            );
        }
    }

    #[test]
    fn challenge_names_invalid_token_only_when_a_token_was_sent() {
        let expected = key_state("libr_secret");
        let missing = check_bearer_env_only(&headers(None), expected).unwrap_err();
        assert_eq!(missing.www_authenticate(), "Bearer");
        let wrong = check_bearer_env_only(&headers(Some("Bearer nope")), expected).unwrap_err();
        assert_eq!(wrong.www_authenticate(), "Bearer error=\"invalid_token\"");
    }

    #[test]
    fn unusable_injected_values_fail_closed() {
        for (key, file) in [
            (Some(""), None),
            (Some("  \n"), None),
            (None, Some(Ok(String::new()))),
            (None, Some(Ok("\n".to_string()))),
            (
                Some("libr_valid"),
                Some(Err(io::Error::from(io::ErrorKind::NotFound))),
            ),
        ] {
            let (state, note) = resolve_env_key(key, file).expect("a key was injected");
            assert_eq!(state, KeyState::DenyAll, "{key:?}");
            assert!(note.is_some(), "{key:?}");
        }
    }

    #[test]
    fn usable_injected_values_are_hashed_and_nothing_injected_means_no_state() {
        assert!(resolve_env_key(None, None).is_none());

        let generated = generate_key().unwrap();
        let (state, note) = resolve_env_key(Some(&format!(" {generated}\n")), None).unwrap();
        assert_eq!(state, KeyState::Key(hash_key(&generated)));
        assert!(note.is_none());

        // The file wins over the variable, and a non-generated key only warns.
        let (state, note) =
            resolve_env_key(Some("from_env"), Some(Ok("from_file".to_string()))).unwrap();
        assert_eq!(state, KeyState::Key(hash_key("from_file")));
        assert!(note.unwrap().contains(ENV_FILE_VAR));
    }

    #[test]
    fn key_file_is_read_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-api-key");
        std::fs::write(&path, "libr_from_file\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(
            read_and_delete_key_file(&path).unwrap().trim(),
            "libr_from_file"
        );
        assert!(!path.exists());
        assert!(read_and_delete_key_file(&path).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_open_to_group_or_others_is_refused_and_deleted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session-api-key");
        std::fs::write(&path, "libr_exposed").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let error = read_and_delete_key_file(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(!path.exists());
    }

    #[test]
    fn local_key_file_is_created_owner_only_and_reused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCAL_KEY_FILE);

        let first = load_or_create_local_key_at(&path).unwrap();
        assert!(looks_like_generated_key(&first));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "the key file must be owner-only"
            );
        }
        // "Restart": the same key must come back so the backend keeps accepting it.
        assert_eq!(load_or_create_local_key_at(&path).unwrap(), first);
    }

    #[test]
    fn local_key_parent_is_created_owner_only() {
        // #3786 G1.2: a missing parent is created through the shared
        // permission helper (ensure_private_dir), not a plain create_dir_all.
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested").join("data");
        let key = load_or_create_local_key_at(&nested.join(LOCAL_KEY_FILE)).unwrap();
        assert!(looks_like_generated_key(&key));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&nested).unwrap().permissions().mode() & 0o777,
                0o700,
                "the missing parent must be created owner-only"
            );
            assert_eq!(
                std::fs::metadata(&nested.join(LOCAL_KEY_FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn local_key_creation_is_deferred_past_capture_env_key() {
        // #3786 G1.2: capture_env_key only captures/removes env vars; the
        // persisted key file is created by ensure_local_key() once the
        // profile is resolved. No existing test sets ENV_KEY_STATE, so this
        // test owns the OnceLock for the process.
        let dir = tempfile::tempdir().unwrap();
        let saved = (
            env::var_os("LIBRAGENT_DATA_DIR"),
            env::var_os(ENV_VAR),
            env::var_os(ENV_FILE_VAR),
        );
        env::remove_var(ENV_VAR);
        env::remove_var(ENV_FILE_VAR);
        env::set_var("LIBRAGENT_DATA_DIR", dir.path());

        capture_env_key();
        assert!(
            !dir.path().join(LOCAL_KEY_FILE).exists(),
            "capture_env_key must not create the local key file"
        );

        ensure_local_key();
        let path = dir.path().join(LOCAL_KEY_FILE);
        assert!(
            path.is_file(),
            "ensure_local_key must create the key file after profile resolution"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        for (name, value) in [
            ("LIBRAGENT_DATA_DIR", saved.0),
            (ENV_VAR, saved.1),
            (ENV_FILE_VAR, saved.2),
        ] {
            match value {
                Some(value) => env::set_var(name, value),
                None => env::remove_var(name),
            }
        }
    }

    #[test]
    fn corrupt_local_key_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCAL_KEY_FILE);
        std::fs::write(&path, "not-a-key\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        let key = load_or_create_local_key_at(&path).unwrap();
        assert!(looks_like_generated_key(&key));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            key,
            "the file must hold the regenerated key"
        );
    }

    #[cfg(unix)]
    #[test]
    fn exposed_local_key_file_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCAL_KEY_FILE);
        std::fs::write(&path, generate_key().unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();

        let error = load_or_create_local_key_at(&path).unwrap_err();
        assert!(error.contains("0600"), "unexpected error: {error}");
    }

    #[test]
    fn local_key_state_denies_by_default_and_accepts_the_owner_key() {
        // Default-deny (#3786): with no env key the startup state comes from the local
        // key file, and requests without the owner's Bearer token are rejected.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCAL_KEY_FILE);
        let key = load_or_create_local_key_at(&path).unwrap();
        let expected = Some(KeyState::Key(hash_key(&key)));

        let rejected = check_bearer_env_only(&headers(None), expected).unwrap_err();
        assert!(!rejected.invalid_token, "no token was sent");
        let wrong =
            check_bearer_env_only(&headers(Some("Bearer libr_wrong")), expected).unwrap_err();
        assert!(wrong.invalid_token);
        check_bearer_env_only(&headers(Some(&format!("Bearer {key}"))), expected).unwrap();
    }

    #[tokio::test]
    async fn guard_answers_401_with_www_authenticate() {
        let routes = guard_env_only(key_state("libr_secret"))
            .map(|| "ok")
            .recover(handle_rejection);

        let denied = warp::test::request().reply(&routes).await;
        assert_eq!(denied.status(), 401);
        assert_eq!(denied.headers().get("www-authenticate").unwrap(), "Bearer");

        let wrong = warp::test::request()
            .header("authorization", "Bearer nope")
            .reply(&routes)
            .await;
        assert_eq!(wrong.status(), 401);
        assert_eq!(
            wrong.headers().get("www-authenticate").unwrap(),
            "Bearer error=\"invalid_token\""
        );

        let allowed = warp::test::request()
            .header("authorization", "Bearer libr_secret")
            .reply(&routes)
            .await;
        assert_eq!(allowed.status(), 200);
    }

    #[tokio::test]
    async fn deny_all_guard_rejects_through_the_real_handler() {
        let routes = guard_env_only(Some(KeyState::DenyAll))
            .map(|| "ok")
            .recover(handle_rejection);
        let reply = warp::test::request()
            .header("authorization", "Bearer libr_secret")
            .reply(&routes)
            .await;
        assert_eq!(reply.status(), 401);
    }

    #[tokio::test]
    async fn guard_is_a_no_op_without_an_injected_key() {
        let routes = guard_env_only(None).map(|| "ok").recover(handle_rejection);
        for request in [
            warp::test::request(),
            warp::test::request().header("authorization", "Bearer libr_anything"),
        ] {
            assert_eq!(request.reply(&routes).await.status(), 200);
        }
    }

    #[tokio::test]
    async fn guard_with_issued_key_permits_valid_and_opens_after_the_last_revoke() {
        use crate::server::pairing;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let raw_key = generate_key().unwrap();
        let hash = pairing::hash_to_hex(&hash_key(&raw_key));
        let issued = pairing::IssuedApiKey {
            id: "key-1".to_string(),
            name: "test-agent".to_string(),
            key_hash: hash,
            created_at: chrono::Utc::now().to_rfc3339(),
            revoked_at: None,
        };
        pairing::save_issued_keys_all(&[issued]).unwrap();

        let routes = guard(
            None,
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        // 1. Valid issued key -> 200 OK
        let ok = warp::test::request()
            .header("authorization", format!("Bearer {raw_key}"))
            .reply(&routes)
            .await;
        assert_eq!(ok.status(), 200);

        // 2. Missing authorization -> 401 Unauthorized
        let missing = warp::test::request().reply(&routes).await;
        assert_eq!(missing.status(), 401);

        // 3. Revoke the last key -> no key left -> the API opens
        pairing::revoke_issued_key("key-1").unwrap();
        assert_eq!(warp::test::request().reply(&routes).await.status(), 200);
    }

    #[tokio::test]
    async fn guard_fails_closed_when_issued_key_file_is_corrupted() {
        use crate::server::pairing;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let file_path = pairing::keys_file_path();
        std::fs::write(&file_path, "{broken json").unwrap();

        let routes = guard(
            None,
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        // Missing key must fail closed with 401 (not allowed through)
        let missing = warp::test::request().reply(&routes).await;
        assert_eq!(missing.status(), 401);
        assert_eq!(missing.headers().get("www-authenticate").unwrap(), "Bearer");

        // Request with bearer token must also fail closed with 401
        let with_token = warp::test::request()
            .header("authorization", "Bearer libr_some_random_key")
            .reply(&routes)
            .await;
        assert_eq!(with_token.status(), 401);
    }

    #[tokio::test]
    async fn guard_with_missing_key_file_allows_unauthenticated() {
        use crate::server::pairing;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let file_path = pairing::keys_file_path();
        assert!(!file_path.exists(), "key file must not exist initially");

        let routes = guard(
            None,
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        // Request without a token -> 200 OK
        assert_eq!(warp::test::request().reply(&routes).await.status(), 200);

        // The file still does not exist afterwards (the guard does not create it)
        assert!(!file_path.exists(), "guard must not create key file");
    }

    #[tokio::test]
    async fn guard_fails_closed_when_issued_key_file_is_corrupted_permits_valid_env_key() {
        use crate::server::pairing;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let file_path = pairing::keys_file_path();
        std::fs::write(&file_path, "{broken json").unwrap();

        let raw_env_key = "libr_env_key_for_bench_testing_1234567890abc";
        let env_key_state = KeyState::Key(hash_key(raw_env_key));

        let routes = guard(
            Some(env_key_state),
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        // 1. Request with valid env-injected key still succeeds
        let valid = warp::test::request()
            .header("authorization", format!("Bearer {raw_env_key}"))
            .reply(&routes)
            .await;
        assert_eq!(valid.status(), 200);

        // 2. Request with wrong key fails
        let wrong = warp::test::request()
            .header("authorization", "Bearer libr_wrong_key")
            .reply(&routes)
            .await;
        assert_eq!(wrong.status(), 401);

        // 3. Request without key fails closed
        let missing = warp::test::request().reply(&routes).await;
        assert_eq!(missing.status(), 401);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn guard_fails_closed_when_issued_key_file_is_unreadable() {
        use crate::server::pairing;
        use std::os::unix::fs::PermissionsExt;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let file_path = pairing::keys_file_path();
        std::fs::write(&file_path, "[]").unwrap();
        std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o644)).unwrap();
        pairing::invalidate_keys_cache();

        let routes = guard(
            None,
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        let missing = warp::test::request().reply(&routes).await;
        assert_eq!(missing.status(), 401);

        let with_token = warp::test::request()
            .header("authorization", "Bearer libr_test_key")
            .reply(&routes)
            .await;
        assert_eq!(with_token.status(), 401);

        let _ = std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o600));
    }

    #[tokio::test]
    async fn deleted_key_returns_401_when_active_keys_remain_and_allows_when_all_deleted() {
        use crate::server::pairing;

        let temp_dir = tempfile::tempdir().unwrap();
        let _guard = pairing::test_env_data_dir(temp_dir.path());

        let raw_key_1 = generate_key().unwrap();
        let raw_key_2 = generate_key().unwrap();

        let key1 = pairing::IssuedApiKey {
            id: "key-1".to_string(),
            name: "agent-1".to_string(),
            key_hash: pairing::hash_to_hex(&hash_key(&raw_key_1)),
            created_at: chrono::Utc::now().to_rfc3339(),
            revoked_at: None,
        };
        let key2 = pairing::IssuedApiKey {
            id: "key-2".to_string(),
            name: "agent-2".to_string(),
            key_hash: pairing::hash_to_hex(&hash_key(&raw_key_2)),
            created_at: chrono::Utc::now().to_rfc3339(),
            revoked_at: None,
        };
        pairing::save_issued_keys_all(&[key1, key2]).unwrap();

        let routes = guard(
            None,
            pairing::has_any_active_issued_key,
            pairing::is_token_accepted_by_issued_keys,
        )
        .map(|| "ok")
        .recover(handle_rejection);

        // 1. Both keys valid
        assert_eq!(
            warp::test::request()
                .header("authorization", format!("Bearer {raw_key_1}"))
                .reply(&routes)
                .await
                .status(),
            200
        );
        assert_eq!(
            warp::test::request()
                .header("authorization", format!("Bearer {raw_key_2}"))
                .reply(&routes)
                .await
                .status(),
            200
        );
        // Request without key is rejected because active keys exist
        assert_eq!(warp::test::request().reply(&routes).await.status(), 401);

        // 2. Delete key-1
        pairing::revoke_issued_key("key-1").unwrap();

        // Key 1 is now rejected with 401
        assert_eq!(
            warp::test::request()
                .header("authorization", format!("Bearer {raw_key_1}"))
                .reply(&routes)
                .await
                .status(),
            401
        );
        // Request without key is still rejected with 401 because key-2 remains active
        assert_eq!(warp::test::request().reply(&routes).await.status(), 401);
        // Key 2 is still accepted with 200
        assert_eq!(
            warp::test::request()
                .header("authorization", format!("Bearer {raw_key_2}"))
                .reply(&routes)
                .await
                .status(),
            200
        );

        // 3. Delete key-2 (last key)
        pairing::revoke_issued_key("key-2").unwrap();

        // When the last key is deleted, the server reverts to unauthenticated loopback access (no key required)
        assert_eq!(warp::test::request().reply(&routes).await.status(), 200);
    }
}
