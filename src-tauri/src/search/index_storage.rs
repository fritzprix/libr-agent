/// Legacy index cleanup module for BM25 message search.
///
/// Session indices are built in memory from SQLite (see `super::service`);
/// nothing is persisted to disk anymore (#3783). This module exists to delete
/// the plaintext `*.idx` files that older versions wrote under
/// `{profile_data_dir}/message_indices/`, and to keep per-session cleanup
/// working while those legacy files still exist.
use std::path::{Path, PathBuf};

/// Returns the directory that holds (or held) legacy index files:
/// `{profile_data_dir}/message_indices`. Does not create the directory.
pub fn get_index_dir() -> Result<PathBuf, String> {
    let profile = crate::profile::resolve_profile();
    Ok(crate::profile::data_dir(profile).join("message_indices"))
}

/// Deletes the legacy index file for a given session if it exists.
///
/// # Arguments
/// * `session_id` - The session ID whose index should be deleted
///
/// # Returns
/// Result indicating success or error message
pub fn delete_index(session_id: &str) -> Result<(), String> {
    let index_path = get_index_dir()?.join(format!("{session_id}.idx"));

    if index_path.exists() {
        std::fs::remove_file(&index_path)
            .map_err(|e| format!("Failed to delete index file: {e}"))?;
        log::info!("🗑️  Deleted search index for session: {session_id}");
    } else {
        log::debug!("No search index file found for session: {session_id}");
    }

    Ok(())
}

/// Deletes all `*.idx` files directly inside `dir`.
/// This is useful when clearing all sessions and their associated data,
/// and for the startup sweep of plaintext indices written by older versions.
///
/// A missing directory is not an error (returns 0). Subdirectories are not
/// traversed; a directory named `*.idx` is left alone.
///
/// # Returns
/// Result with the count of deleted files, or error message
pub fn delete_all_indices(dir: &Path) -> Result<usize, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Failed to read index directory: {e}")),
    };

    let mut deleted = 0;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read index directory entry: {e}"))?;
        let path = entry.path();
        let is_legacy_idx = path.is_file() && path.extension().is_some_and(|ext| ext == "idx");
        if is_legacy_idx {
            std::fs::remove_file(&path)
                .map_err(|e| format!("Failed to delete {}: {e}", path.display()))?;
            deleted += 1;
        }
    }

    Ok(deleted)
}

/// Startup sweep (#3783): deletes plaintext `*.idx` index files left behind by
/// versions that persisted the BM25 index to disk. Returns the deleted count;
/// the caller logs it.
pub fn cleanup_legacy_indices() -> Result<usize, String> {
    delete_all_indices(&get_index_dir()?)
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_delete_all_indices_removes_only_idx_files() {
        let temp_dir = tempfile::tempdir().unwrap();
        let dir = temp_dir.path();
        std::fs::write(dir.join("a.idx"), b"plaintext").unwrap();
        std::fs::write(dir.join("b.idx"), b"plaintext").unwrap();
        std::fs::write(dir.join("keep.txt"), b"keep").unwrap();
        std::fs::create_dir(dir.join("nested.idx")).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("c.idx"), b"plaintext").unwrap();

        let deleted = super::delete_all_indices(dir).unwrap();

        assert_eq!(deleted, 2);
        assert!(!dir.join("a.idx").exists());
        assert!(!dir.join("b.idx").exists());
        assert!(dir.join("keep.txt").exists());
        assert!(dir.join("nested.idx").is_dir());
        assert!(dir.join("sub").join("c.idx").exists());
    }

    #[test]
    fn test_delete_all_indices_missing_dir_is_ok() {
        let temp_dir = tempfile::tempdir().unwrap();
        let deleted = super::delete_all_indices(&temp_dir.path().join("nope")).unwrap();
        assert_eq!(deleted, 0);
    }
}
