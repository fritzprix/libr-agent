//! Persistent device key for the P2P endpoint (#3658).

use std::fs;
use std::path::{Path, PathBuf};

use iroh::SecretKey;

const KEY_FILE_NAME: &str = "p2p_device_key";

/// Path of the device secret key file in the profile data directory.
pub fn key_file_path() -> PathBuf {
    crate::profile::data_dir(crate::profile::resolve_profile()).join(KEY_FILE_NAME)
}

/// Loads the device key, creating and persisting it on first start (#3658).
///
/// The key file holds the raw 32-byte secret. On Unix it is created with mode
/// `0600` upfront, following `server/pairing/key_store.rs`.
pub fn load_or_create_device_key() -> anyhow::Result<SecretKey> {
    load_or_create_device_key_at(&key_file_path())
}

/// Loads or creates the device key at `path` (the testable seam).
pub fn load_or_create_device_key_at(path: &Path) -> anyhow::Result<SecretKey> {
    if path.exists() {
        let bytes = fs::read(path)?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| {
            anyhow::anyhow!(
                "device key file {} must hold exactly 32 bytes",
                path.display()
            )
        })?;
        Ok(SecretKey::from_bytes(&arr))
    } else {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let key = SecretKey::generate();
        // Create the file with mode 0600 upfront on Unix: no umask window
        // with the raw private key on disk, and failures propagate.
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)?;
            file.write_all(&key.to_bytes())?;
        }
        #[cfg(not(unix))]
        fs::write(path, key.to_bytes())?;
        Ok(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_is_created_once_and_reused_after_restart() {
        let dir =
            std::env::temp_dir().join(format!("libragent_p2p_key_test_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(KEY_FILE_NAME);

        // First start creates the key.
        let first = load_or_create_device_key_at(&path).unwrap();
        // "Restart": loading again must reuse the very same key.
        let second = load_or_create_device_key_at(&path).unwrap();

        assert_eq!(first.to_bytes(), second.to_bytes());
        assert_eq!(first.public(), second.public());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn wrong_length_key_file_is_rejected() {
        let dir =
            std::env::temp_dir().join(format!("libragent_p2p_key_bad_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(KEY_FILE_NAME);
        fs::write(&path, [0u8; 16]).unwrap();

        assert!(load_or_create_device_key_at(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
