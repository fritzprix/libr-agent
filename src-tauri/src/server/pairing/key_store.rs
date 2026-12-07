use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::RwLock;

use super::super::api_key::{hash_key, hashes_equal, KeyHash};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IssuedApiKey {
    pub id: String,
    pub name: String,
    /// Hex-encoded SHA-256 hash of the key
    pub key_hash: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

static KEYS_CACHE: RwLock<Option<Result<Vec<IssuedApiKey>, String>>> = RwLock::new(None);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuedApiKeySummary {
    pub id: String,
    pub name: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

pub fn hash_to_hex(hash: &KeyHash) -> String {
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hex_to_hash(hex: &str) -> Option<KeyHash> {
    if hex.len() != 64 {
        return None;
    }
    let mut hash = [0u8; 32];
    for (i, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let str_chunk = std::str::from_utf8(chunk).ok()?;
        hash[i] = u8::from_str_radix(str_chunk, 16).ok()?;
    }
    Some(hash)
}

const KEY_FILE_NAME: &str = "session_api_keys.json";

pub fn keys_file_path() -> PathBuf {
    let data_dir = crate::profile::data_dir(crate::profile::resolve_profile());
    data_dir.join(KEY_FILE_NAME)
}

pub fn invalidate_keys_cache() {
    if let Ok(mut guard) = KEYS_CACHE.write() {
        *guard = None;
    }
}

pub fn load_issued_keys() -> Result<Vec<IssuedApiKey>, String> {
    if let Ok(guard) = KEYS_CACHE.read() {
        if let Some(Ok(keys)) = guard.as_ref() {
            return Ok(keys.clone());
        }
    }

    let path = keys_file_path();
    let res = load_issued_keys_from_path(&path);

    if let Ok(mut guard) = KEYS_CACHE.write() {
        if let Ok(keys) = &res {
            *guard = Some(Ok(keys.clone()));
        } else {
            *guard = None;
        }
    }

    res
}

fn load_issued_keys_from_path(path: &std::path::Path) -> Result<Vec<IssuedApiKey>, String> {
    match fs::metadata(path) {
        Ok(_meta) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if _meta.permissions().mode() & 0o077 != 0 {
                    return Err(
                        "key file must not be accessible by group or others (use mode 0600)"
                            .to_string(),
                    );
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(e) => {
            return Err(format!("failed to check key file metadata: {e}"));
        }
    }

    let contents = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read key file: {e}")),
    };

    let keys: Vec<IssuedApiKey> =
        serde_json::from_str(&contents).map_err(|e| format!("failed to parse key file: {e}"))?;

    Ok(keys)
}

pub fn save_issued_keys_all(keys: &[IssuedApiKey]) -> Result<(), std::io::Error> {
    let path = keys_file_path();
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "invalid key file path")
    })?;
    fs::create_dir_all(parent)?;

    let json = serde_json::to_string_pretty(keys).map_err(std::io::Error::other)?;

    // Atomic write: write to temp file in same directory, sync to disk, then rename/persist
    let mut temp_file = tempfile::NamedTempFile::new_in(parent)?;

    use std::io::Write;
    temp_file.write_all(json.as_bytes())?;
    temp_file.flush()?;
    temp_file.as_file().sync_all()?;

    temp_file.persist(&path).map_err(|e| e.error)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }

    if let Ok(mut guard) = KEYS_CACHE.write() {
        *guard = Some(Ok(keys.to_vec()));
    }
    Ok(())
}

pub(super) fn save_new_key(key: &IssuedApiKey) -> Result<(), std::io::Error> {
    let mut keys = load_issued_keys().map_err(std::io::Error::other)?;
    keys.push(key.clone());
    save_issued_keys_all(&keys)
}

/// Returns true if there is any active key in the persistent store.
/// Returns Err if the key store could not be read or parsed (fail-closed signal).
pub fn has_any_active_issued_key() -> Result<bool, String> {
    let keys = load_issued_keys()?;
    Ok(keys.iter().any(|key| key.revoked_at.is_none()))
}

/// Verifies whether the provided token matches any active issued API key.
pub fn is_token_accepted_by_issued_keys(token: &str) -> bool {
    let Ok(keys) = load_issued_keys() else {
        return false;
    };
    let token_hash = hash_key(token);
    keys.iter()
        .filter(|key| key.revoked_at.is_none())
        .any(|key| {
            if let Some(expected_hash) = hex_to_hash(&key.key_hash) {
                hashes_equal(&token_hash, &expected_hash)
            } else {
                false
            }
        })
}

pub fn list_issued_keys() -> Result<Vec<IssuedApiKeySummary>, String> {
    invalidate_keys_cache();
    let keys = load_issued_keys()?;
    Ok(keys
        .into_iter()
        .filter(|k| k.revoked_at.is_none())
        .map(|k| IssuedApiKeySummary {
            id: k.id,
            name: k.name,
            created_at: k.created_at,
            revoked_at: None,
        })
        .collect())
}

/// Revoking a key deletes it from the persistent key file (does not keep a revoked_at tombstone).
pub fn revoke_issued_key(id: &str) -> Result<(), String> {
    let mut keys =
        load_issued_keys().map_err(|e| format!("Cannot delete key: key storage error: {e}"))?;
    let original_len = keys.len();
    keys.retain(|k| k.id != id);

    if keys.len() == original_len {
        return Err("API key not found".to_string());
    }

    save_issued_keys_all(&keys).map_err(|e| format!("Failed to update keys: {e}"))?;
    Ok(())
}
