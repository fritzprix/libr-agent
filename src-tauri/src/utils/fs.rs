use std::path::Path;
use std::process::Command;
use tokio::fs;
use tokio::io::AsyncReadExt;

/// Reads a file into a byte vector, ensuring it does not exceed the specified maximum size.
///
/// This function attempts to read up to `max_size + 1` bytes to detect if the file exceeds
/// the limit. If the file is larger, it returns an error. This prevents large memory allocations
/// and handles potential race conditions (TOCTOU) where the file size changes between check and read.
///
/// # Arguments
/// * `path` - The path to the file to read.
/// * `max_size` - The maximum allowed file size in bytes.
///
/// # Returns
/// * `Ok(Vec<u8>)` - The file content if within limits.
/// * `Err(String)` - Error if file is too large or cannot be read.
pub async fn read_file_with_limit(path: &Path, max_size: u64) -> Result<Vec<u8>, String> {
    let file = fs::File::open(path)
        .await
        .map_err(|e| format!("Failed to open file: {}", e))?;

    let metadata = file
        .metadata()
        .await
        .map_err(|e| format!("Failed to get metadata: {}", e))?;

    if metadata.len() > max_size {
        return Err(format!(
            "File too large: {} bytes (max: {} bytes)",
            metadata.len(),
            max_size
        ));
    }

    // Compute max_size + 1 with overflow checking to avoid panic/wrap on u64::MAX
    let max_size_plus_one = max_size
        .checked_add(1)
        .ok_or_else(|| "Configured maximum file size is too large to handle safely".to_string())?;

    // Allocate buffer based on file size, but capped at max_size_plus_one (for overflow check)
    let capacity = (metadata.len() as usize).min(max_size_plus_one as usize);
    let mut buffer = Vec::with_capacity(capacity);

    // Read up to max_size_plus_one bytes to detect if file is larger
    let bytes_read = file
        .take(max_size_plus_one)
        .read_to_end(&mut buffer)
        .await
        .map_err(|e| format!("Failed to read file: {}", e))?;

    if bytes_read as u64 > max_size {
        return Err(format!(
            "File too large: exceeds maximum allowed size of {} bytes",
            max_size
        ));
    }

    Ok(buffer)
}

/// Opens the specified path in the system's default file manager.
///
/// This function handles the OS-specific commands to open a directory or file
/// in Explorer (Windows), Finder (macOS), or a compatible file manager (Linux).
///
/// # Arguments
/// * `path` - The path to open.
///
/// # Returns
/// * `Result<(), String>` - Ok if the command was spawned successfully, Err otherwise.
pub fn open_in_file_manager<P: AsRef<Path>>(path: P) -> Result<(), String> {
    let path = path.as_ref();

    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("explorer");
        cmd.arg(path);
        crate::utils::env::apply_isolated_env(&mut cmd);
        cmd.spawn()
            .map_err(|e| format!("Failed to open Explorer: {}", e))?;
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(path);
        crate::utils::env::apply_isolated_env(&mut cmd);
        cmd.spawn()
            .map_err(|e| format!("Failed to open Finder: {}", e))?;
    }

    #[cfg(target_os = "linux")]
    {
        // Prioritize xdg-open which respects the user's default file manager
        let file_managers = ["xdg-open", "nautilus", "dolphin", "thunar", "pcmanfm"];
        let mut opened = false;
        let mut errors: Vec<String> = Vec::new();

        for fm in &file_managers {
            let mut cmd = Command::new(fm);
            cmd.arg(path);
            crate::utils::env::apply_isolated_env(&mut cmd);

            match cmd.spawn() {
                Ok(_) => {
                    opened = true;
                    break;
                }
                Err(e) => {
                    errors.push(format!("{}: {}", fm, e));
                }
            }
        }

        if !opened {
            let error_details = if errors.is_empty() {
                String::new()
            } else {
                format!("\n\nAttempted commands and errors:\n{}", errors.join("\n"))
            };
            return Err(format!(
                "No file manager found. Supported: nautilus, dolphin, thunar, pcmanfm, xdg-open{}",
                error_details
            ));
        }
    }

    Ok(())
}

/// Default maximum number of entries allowed in a single extracted ZIP archive (#3182).
pub const DEFAULT_ZIP_MAX_ENTRIES: usize = 4_096;

/// Default maximum decompressed bytes allowed for a single ZIP entry (50 MiB, #3182).
pub const DEFAULT_ZIP_MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

/// Default maximum total decompressed bytes allowed across all ZIP entries (200 MiB, #3182).
pub const DEFAULT_ZIP_MAX_TOTAL_BYTES: u64 = 200 * 1024 * 1024;

/// Decompression bounds enforced by [`extract_zip_secure_with_limits`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZipExtractLimits {
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for ZipExtractLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_ZIP_MAX_ENTRIES,
            max_file_bytes: DEFAULT_ZIP_MAX_FILE_BYTES,
            max_total_bytes: DEFAULT_ZIP_MAX_TOTAL_BYTES,
        }
    }
}

/// Sanitize a Unix permission mode from an untrusted ZIP archive (#3182).
///
/// Strips file-type bits, special permission bits (SUID `0o4000`, SGID `0o2000`,
/// sticky `0o1000`), and group/world write bits (`0o022`), while ensuring the
/// extracting user retains read/write access (and execute/traverse for directories).
#[cfg(unix)]
fn sanitize_unix_mode(raw_mode: u32, is_dir: bool) -> u32 {
    let base = raw_mode & 0o755;
    if is_dir {
        base | 0o700
    } else {
        base | 0o600
    }
}

/// Securely extracts a ZIP archive to a target directory, protecting against Zip Slip,
/// decompression bombs, and unsafe Unix mode bits (#3182).
///
/// This function iterates through the archive and uses `enclosed_name()` to ensure
/// that file paths are safe and do not escape the target directory.
pub fn extract_zip_secure<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_dir: &Path,
) -> Result<(), String> {
    extract_zip_secure_with_limits(archive, target_dir, ZipExtractLimits::default())
}

/// Securely extracts a ZIP archive to `target_dir` enforcing explicit entry-count,
/// per-file, and total decompressed byte caps while streaming each entry (#3182).
pub fn extract_zip_secure_with_limits<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_dir: &Path,
    limits: ZipExtractLimits,
) -> Result<(), String> {
    use std::io::Read;

    if archive.len() > limits.max_entries {
        return Err(format!(
            "ZIP archive exceeds maximum entry count ({} > {})",
            archive.len(),
            limits.max_entries
        ));
    }

    // Canonicalize target_dir so that starts_with checks are robust against
    // symlinks present in the target directory path itself
    let canonical_target_dir = target_dir.canonicalize().map_err(|e| e.to_string())?;
    let mut total_written: u64 = 0;

    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| e.to_string())?;

        // Reject symlink entries — extracting them can create symbolic links pointing
        // outside the target directory, bypassing path validation entirely
        #[cfg(unix)]
        if file
            .unix_mode()
            .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            continue;
        }

        // Use enclosed_name() to validate path against Zip Slip
        let outpath = match file.enclosed_name() {
            Some(path) => path.to_owned(),
            None => {
                // Skip invalid paths (containing .. or absolute paths)
                continue;
            }
        };

        let full_path = canonical_target_dir.join(&outpath);

        // Double verification: ensure resolved path is within canonical target_dir
        if !full_path.starts_with(&canonical_target_dir) {
            return Err(format!(
                "Security violation: Path traversal detected: {}",
                outpath.display()
            ));
        }

        let is_dir = file.name().ends_with('/');
        if is_dir {
            std::fs::create_dir_all(&full_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(p) = full_path.parent() {
                if !p.exists() {
                    std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
                }
            }
            let remaining_total = limits.max_total_bytes.saturating_sub(total_written);
            let entry_cap = limits.max_file_bytes.min(remaining_total);

            let copied = {
                let mut outfile = std::fs::File::create(&full_path).map_err(|e| e.to_string())?;
                let mut limited = (&mut file).take(entry_cap.saturating_add(1));
                std::io::copy(&mut limited, &mut outfile).map_err(|e| e.to_string())?
            };

            if copied > entry_cap {
                let _ = std::fs::remove_file(&full_path);
                if copied > limits.max_file_bytes {
                    return Err(format!(
                        "ZIP entry '{}' exceeds maximum decompressed file size ({} bytes)",
                        outpath.display(),
                        limits.max_file_bytes
                    ));
                }
                return Err(format!(
                    "ZIP archive exceeds maximum total decompressed size ({} bytes)",
                    limits.max_total_bytes
                ));
            }
            total_written = total_written.saturating_add(copied);
        }

        // Restore sanitized permissions on Unix (strip SUID/SGID/sticky and group/world write)
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(mode) = file.unix_mode() {
                let safe_mode = sanitize_unix_mode(mode, is_dir);
                std::fs::set_permissions(&full_path, std::fs::Permissions::from_mode(safe_mode))
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use tempfile::{tempdir, NamedTempFile};

    fn build_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Cursor<Vec<u8>> {
        let mut buf = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            for (name, data, mode) in entries {
                let mut opts = zip::write::FileOptions::default();
                if let Some(m) = mode {
                    opts = opts.unix_permissions(*m);
                }
                writer.start_file(*name, opts).expect("start_file");
                writer.write_all(data).expect("write_all");
            }
            writer.finish().expect("finish zip");
        }
        buf.set_position(0);
        buf
    }

    #[test]
    fn extract_zip_rejects_archives_exceeding_entry_cap() {
        let cursor = build_zip(&[
            ("a.txt", b"a", None),
            ("b.txt", b"b", None),
            ("c.txt", b"c", None),
        ]);
        let mut archive = zip::ZipArchive::new(cursor).expect("open zip");
        let dir = tempdir().expect("tempdir");

        let err = extract_zip_secure_with_limits(
            &mut archive,
            dir.path(),
            ZipExtractLimits {
                max_entries: 2,
                max_file_bytes: 1024,
                max_total_bytes: 4096,
            },
        )
        .expect_err("entry cap must fail");
        assert!(err.contains("maximum entry count"), "{err}");
    }

    #[test]
    fn extract_zip_rejects_entry_exceeding_per_file_cap_and_cleans_up() {
        let cursor = build_zip(&[("big.txt", b"0123456789", None)]);
        let mut archive = zip::ZipArchive::new(cursor).expect("open zip");
        let dir = tempdir().expect("tempdir");

        let err = extract_zip_secure_with_limits(
            &mut archive,
            dir.path(),
            ZipExtractLimits {
                max_entries: 10,
                max_file_bytes: 5,
                max_total_bytes: 100,
            },
        )
        .expect_err("per-file cap must fail");
        assert!(err.contains("maximum decompressed file size"), "{err}");
        assert!(
            !dir.path().join("big.txt").exists(),
            "oversized partial file must be removed"
        );
    }

    #[test]
    fn extract_zip_rejects_archive_exceeding_total_decompressed_cap() {
        let cursor = build_zip(&[("a.txt", b"12345", None), ("b.txt", b"67890", None)]);
        let mut archive = zip::ZipArchive::new(cursor).expect("open zip");
        let dir = tempdir().expect("tempdir");

        let err = extract_zip_secure_with_limits(
            &mut archive,
            dir.path(),
            ZipExtractLimits {
                max_entries: 10,
                max_file_bytes: 8,
                max_total_bytes: 8,
            },
        )
        .expect_err("total decompressed cap must fail");
        assert!(err.contains("maximum total decompressed size"), "{err}");
        assert!(
            !dir.path().join("b.txt").exists(),
            "file exceeding total cap must be removed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn extract_zip_strips_special_unix_mode_bits_and_keeps_safe_permissions() {
        use std::os::unix::fs::PermissionsExt;

        assert_eq!(sanitize_unix_mode(0o6777, false), 0o755);
        assert_eq!(sanitize_unix_mode(0o4755, false), 0o755);
        assert_eq!(sanitize_unix_mode(0o2644, false), 0o644);
        assert_eq!(sanitize_unix_mode(0o0000, false), 0o600);
        assert_eq!(sanitize_unix_mode(0o6777, true), 0o755);
        assert_eq!(sanitize_unix_mode(0o0000, true), 0o700);

        let cursor = build_zip(&[
            ("suid.sh", b"#!/bin/sh\n", Some(0o6777)),
            ("locked.txt", b"hi", Some(0o0000)),
        ]);
        let mut archive = zip::ZipArchive::new(cursor).expect("open zip");
        let dir = tempdir().expect("tempdir");

        extract_zip_secure(&mut archive, dir.path()).expect("extract should succeed");

        let suid_mode = std::fs::metadata(dir.path().join("suid.sh"))
            .expect("suid metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(
            suid_mode, 0o755,
            "SUID/SGID/sticky and group/world write bits must be stripped"
        );

        let locked_mode = std::fs::metadata(dir.path().join("locked.txt"))
            .expect("locked metadata")
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(
            locked_mode, 0o600,
            "extracted files must remain user-accessible"
        );
    }

    #[tokio::test]
    async fn test_read_file_with_limit_success() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "Hello world").unwrap();
        // Flush to ensure data is written
        file.as_file().sync_all().unwrap();

        let path = file.path().to_path_buf();

        // "Hello world\n" is 12 bytes on unix (or more on windows)
        // Use a limit of 100 bytes
        let result = read_file_with_limit(&path, 100).await;
        assert!(result.is_ok(), "Should read small file successfully");

        let content = result.unwrap();
        assert!(!content.is_empty());
    }

    #[tokio::test]
    async fn test_read_file_with_limit_failure() {
        let mut file = NamedTempFile::new().unwrap();
        writeln!(file, "Hello world").unwrap();
        file.as_file().sync_all().unwrap();

        let path = file.path().to_path_buf();

        // Limit 5 bytes. File is > 10.
        let result = read_file_with_limit(&path, 5).await;
        assert!(result.is_err(), "Should fail for large file");

        let err = result.unwrap_err();
        assert!(err.contains("File too large"));
    }
}
