use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use walkdir::WalkDir;

use crate::commands::migration_commands::models::{
    MAX_SINGLE_FILE_BYTES, MAX_TOTAL_DECOMPRESSED_BYTES,
};
use crate::mcp::builtin::utils::{
    path_starts_with, strip_windows_verbatim_prefix, SecurityValidator,
};

/// Enforces per-entry and total decompressed-byte caps while entries are
/// streamed, so a crafted archive cannot exhaust local disk (#3183).
#[derive(Clone, Copy)]
pub(crate) struct DecompressionBudget {
    per_entry_limit: u64,
    total_limit: u64,
    total_read: u64,
}

impl DecompressionBudget {
    pub(crate) fn new() -> Self {
        Self::with_limits(MAX_SINGLE_FILE_BYTES, MAX_TOTAL_DECOMPRESSED_BYTES)
    }

    pub(crate) fn with_limits(per_entry_limit: u64, total_limit: u64) -> Self {
        Self {
            per_entry_limit,
            total_limit,
            total_read: 0,
        }
    }

    /// Reject an entry whose header already declares a decompressed size
    /// above the per-entry limit, before any bytes are written.
    pub(crate) fn check_declared_size(
        &self,
        entry_name: &str,
        declared: u64,
    ) -> Result<(), String> {
        if declared > self.per_entry_limit {
            return Err(format!(
                "'{entry_name}' declares {} decompressed bytes, above the per-entry limit of {}",
                declared, self.per_entry_limit
            ));
        }
        Ok(())
    }

    /// Reject once an externally accumulated decompressed total (e.g. header
    /// sizes of entries that are only listed, not streamed) passes the cap.
    pub(crate) fn check_total(&self, entry_name: &str, total: u64) -> Result<(), String> {
        if total > self.total_limit {
            return Err(format!(
                "'{entry_name}' pushed total decompressed bytes ({}) above the limit of {}",
                total, self.total_limit
            ));
        }
        Ok(())
    }

    /// Read one entry fully into memory under the budget (JSON sections).
    pub(crate) fn read_entry_to_string<R: Read>(
        &mut self,
        entry_name: &str,
        entry: &mut R,
    ) -> Result<String, String> {
        let bytes = self.read_entry_bytes(entry_name, entry)?;
        String::from_utf8(bytes).map_err(|e| format!("'{entry_name}' is not valid UTF-8: {e}"))
    }

    /// Read one entry fully into a byte vector under the budget.
    pub(crate) fn read_entry_bytes<R: Read>(
        &mut self,
        entry_name: &str,
        entry: &mut R,
    ) -> Result<Vec<u8>, String> {
        let mut content = Vec::new();
        let read = self
            .read_into(entry_name, entry, &mut content)
            .map_err(|e| format!("Failed to read '{entry_name}': {e}"))?;
        self.record(entry_name, read)?;
        Ok(content)
    }

    /// Stream one entry into a file under the budget (extracted files).
    pub(crate) fn copy_entry<R: Read, W: Write>(
        &mut self,
        entry_name: &str,
        entry: &mut R,
        outfile: &mut W,
    ) -> Result<(), String> {
        let read = self
            .read_into(entry_name, entry, outfile)
            .map_err(|e| format!("Failed to extract '{entry_name}': {e}"))?;
        self.record(entry_name, read)
    }

    fn read_into<R: Read, W: ?Sized + Write>(
        &self,
        _entry_name: &str,
        entry: &mut R,
        sink: &mut W,
    ) -> std::io::Result<u64> {
        let allowance = self.per_entry_limit.saturating_add(1);
        let mut limited = (&mut *entry).take(allowance);
        let copied = std::io::copy(&mut limited, sink)?;
        if copied > self.per_entry_limit {
            return Err(std::io::Error::other(format!(
                "decompressed size exceeds the per-entry limit of {}",
                self.per_entry_limit
            )));
        }
        Ok(copied)
    }

    fn record(&mut self, entry_name: &str, read: u64) -> Result<(), String> {
        self.total_read = self.total_read.saturating_add(read);
        if self.total_read > self.total_limit {
            return Err(format!(
                "'{entry_name}' pushed total decompressed bytes ({}) above the limit of {}",
                self.total_read, self.total_limit
            ));
        }
        Ok(())
    }
}

impl Default for DecompressionBudget {
    fn default() -> Self {
        Self::new()
    }
}

/// Zip every non-symlink entry under `source_dir` into `writer` using
/// `zip_prefix/<relative-path>` entry names.
pub(crate) fn zip_directory_under_prefix<W: Write + std::io::Seek>(
    source_dir: &Path,
    zip_prefix: &str,
    writer: &mut zip::ZipWriter<W>,
    options: zip::write::FileOptions,
    mut on_progress: Option<&mut dyn FnMut(u32)>,
) -> Result<usize, String> {
    if !source_dir.exists() {
        return Ok(0);
    }

    let walk: Vec<_> = WalkDir::new(source_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .collect();
    let total_files = walk.len().max(1);
    let mut buffer = Vec::new();
    let mut written = 0usize;
    let prefix = zip_prefix.trim_matches('/');

    for (i, entry) in walk.into_iter().enumerate() {
        let path = entry.path();
        let metadata = path.symlink_metadata().map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() {
            continue;
        }

        let name = path.strip_prefix(source_dir).map_err(|e| e.to_string())?;
        let name_str = name.to_string_lossy().replace('\\', "/");
        if name_str.is_empty() {
            continue;
        }

        let zip_path = format!("{prefix}/{name_str}");

        if path.is_dir() {
            writer
                .add_directory(&zip_path, options)
                .map_err(|e| e.to_string())?;
        } else {
            writer
                .start_file(&zip_path, options)
                .map_err(|e| e.to_string())?;
            let mut f = File::open(path).map_err(|e| e.to_string())?;
            f.read_to_end(&mut buffer).map_err(|e| e.to_string())?;
            writer.write_all(&buffer).map_err(|e| e.to_string())?;
            buffer.clear();
            written += 1;
        }

        if let Some(cb) = on_progress.as_mut() {
            let pct = ((i + 1) * 100 / total_files) as u32;
            cb(pct.min(100));
        }
    }

    Ok(written)
}

/// Extract zip entries whose names start with `zip_prefix/` into `target_dir`,
/// with ZIP-slip protection scoped to `target_dir` and decompressed-byte caps
/// enforced through `budget` (#3183).
pub(crate) fn extract_zip_prefix(
    archive: &mut zip::ZipArchive<std::io::Cursor<&[u8]>>,
    zip_prefix: &str,
    target_dir: &Path,
    conflict_strategy: &str,
    budget: &mut DecompressionBudget,
) -> Result<(usize, usize, Vec<String>), String> {
    let mut success = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();

    fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let security_validator = SecurityValidator::new_scoped_with_base_dir(target_dir.to_path_buf());
    let prefix = format!("{}/", zip_prefix.trim_matches('/'));
    let file_names: Vec<String> = archive.file_names().map(|n| n.to_string()).collect();

    for name in file_names {
        if !name.starts_with(&prefix) {
            continue;
        }
        let mut entry = archive.by_name(&name).map_err(|e| e.to_string())?;
        if !entry.is_file() {
            continue;
        }

        budget.check_declared_size(&name, entry.size())?;

        let cleaned_name = name.strip_prefix(&prefix).unwrap_or(&name);
        let outpath = match security_validator.validate_path_for_write(cleaned_name) {
            Ok(path) => path,
            Err(e) => {
                errors.push(format!("ZIP Slip blocked for '{}': {}", name, e));
                continue;
            }
        };

        if outpath.exists() && (conflict_strategy == "skip" || conflict_strategy == "merge") {
            skipped += 1;
            continue;
        }

        if let Some(parent) = outpath.parent() {
            fs::create_dir_all(parent).ok();
        }

        match File::create(&outpath) {
            Ok(mut outfile) => {
                if let Err(e) = budget.copy_entry(&name, &mut entry, &mut outfile) {
                    drop(outfile);
                    fs::remove_file(&outpath).ok();
                    return Err(e);
                } else {
                    success += 1;
                }
            }
            Err(e) => errors.push(format!("Failed to create '{}': {}", outpath.display(), e)),
        }
    }

    Ok((success, skipped, errors))
}

/// True when the archive contains at least one file entry under `zip_prefix/`.
pub(crate) fn archive_has_file_prefix(
    archive: &zip::ZipArchive<std::io::Cursor<&[u8]>>,
    zip_prefix: &str,
) -> bool {
    let prefix = format!("{}/", zip_prefix.trim_matches('/'));
    archive
        .file_names()
        .any(|name| name.starts_with(&prefix) && !name.ends_with('/') && name.len() > prefix.len())
}

/// Resolve a writable export path for the folder the user chose (#3311).
///
/// The destination comes from an OS folder picker, so any existing folder is a
/// valid target. One rule is enforced instead of one location, and every
/// rejection names the rule that failed: the path must name a file inside an
/// existing folder, with no `..` component and no symlink leading out of that
/// folder. The returned path is canonicalized; callers must write to it.
pub(crate) fn validate_export_output_path(output_path: &str) -> Result<PathBuf, String> {
    let path = Path::new(output_path);

    // Rule 1: no `..` component. Checked on the raw path, because a rooted path
    // that climbs back below its root still names a different folder.
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return Err(format!(
            "내보내기 경로에는 상위 폴더(..)를 포함할 수 없습니다: {output_path}"
        ));
    }

    // Rule 2: a file name, not a folder. A trailing separator is not a
    // component, so `Path::file_name` would otherwise report the folder name.
    if output_path.ends_with(['/', '\\']) {
        return Err(format!(
            "내보내기 경로는 폴더가 아니라 저장할 파일 이름까지어야 합니다: {output_path}"
        ));
    }
    let file_name = path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| format!("내보내기 경로는 저장할 파일 이름이 필요합니다: {output_path}"))?;

    // Rule 3: the folder must exist and be a folder. Canonicalizing it resolves
    // symlinks in the folder the user picked, so containment is measured
    // against the real folder.
    let parent = path.parent().ok_or_else(|| {
        format!("내보내기 경로는 폴더 경로와 파일 이름이 필요합니다: {output_path}")
    })?;
    let canonical_parent = fs::canonicalize(parent).map_err(|_| {
        format!(
            "내보내기 폴더({})를 찾을 수 없거나 폴더가 아닙니다.",
            parent.display()
        )
    })?;
    if !canonical_parent.is_dir() {
        return Err(format!(
            "내보내기 폴더({})가 폴더가 아닙니다.",
            parent.display()
        ));
    }

    // Rule 4: an existing target must be a plain file, and a symlink target
    // must stay inside the chosen folder.
    if let Ok(target) = fs::symlink_metadata(path) {
        let target_type = target.file_type();
        if target_type.is_dir() {
            return Err(format!(
                "내보내기 대상({output_path})은 폴더입니다. 파일 경로를 지정해 주세요."
            ));
        }
        if target_type.is_symlink() {
            let resolved = fs::canonicalize(path)
                .map_err(|e| format!("내보내기 대상의 바로가기를 확인할 수 없습니다: {e}"))?;
            if !path_starts_with(&resolved, &canonical_parent) {
                return Err(format!(
                    "내보내기 대상의 바로가기가 선택한 폴더 밖을 가리킵니다: {output_path}"
                ));
            }
        }
    }

    // `fs::canonicalize` yields Windows verbatim paths (`\\?\C:\...`); the
    // result is written to disk and shown to the user, so keep the normal form.
    Ok(PathBuf::from(strip_windows_verbatim_prefix(
        &canonical_parent.join(file_name).to_string_lossy(),
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::FileOptions;
    use zip::CompressionMethod;

    /// Build a zip with `count` entries, each `entry_bytes` of zeros, plus an
    /// optional single named entry with the given content.
    fn make_zip(entries: &[(&str, usize)]) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut writer = zip::ZipWriter::new(Cursor::new(&mut buf));
            let options = FileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, len) in entries {
                writer.start_file(name.to_string(), options).unwrap();
                std::io::copy(&mut std::io::repeat(0).take(*len as u64), &mut writer).unwrap();
            }
            writer.finish().unwrap();
        }
        buf
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "libragent-zipfs-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn budget_rejects_entry_above_per_entry_limit() {
        let zip_bytes = make_zip(&[("a.txt", 4096)]);
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes[..])).unwrap();
        let mut budget = DecompressionBudget::with_limits(1024, 10_000);
        let mut entry = archive.by_name("a.txt").unwrap();
        let err = budget
            .read_entry_bytes("a.txt", &mut entry)
            .expect_err("4096 bytes must exceed the 1024 per-entry limit");
        assert!(err.contains("per-entry limit"), "unexpected error: {err}");
    }

    #[test]
    fn budget_rejects_total_above_total_limit() {
        let zip_bytes = make_zip(&[("a.txt", 100), ("b.txt", 100), ("c.txt", 100)]);
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes[..])).unwrap();
        let mut budget = DecompressionBudget::with_limits(1024, 250);
        for name in ["a.txt", "b.txt", "c.txt"] {
            let mut entry = archive.by_name(name).unwrap();
            let result = budget.read_entry_bytes(name, &mut entry);
            if name == "c.txt" {
                let err = result.expect_err("300 total bytes must exceed the 250 total limit");
                assert!(
                    err.contains("total decompressed bytes"),
                    "unexpected: {err}"
                );
            } else {
                result.unwrap();
            }
        }
    }

    #[test]
    fn budget_rejects_forged_declared_size() {
        let budget = DecompressionBudget::with_limits(1024, 10_000);
        assert!(budget.check_declared_size("a.txt", 1024).is_ok());
        let err = budget
            .check_declared_size("a.txt", 1025)
            .expect_err("declared size above limit must be rejected");
        assert!(err.contains("per-entry limit"), "unexpected: {err}");
    }

    #[test]
    fn file_size_gate_rejects_files_above_total_cap() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = temp_dir("size-gate");
        let big = dir.join("big.bin");
        let mut f = fs::File::create(&big).unwrap();
        f.seek(SeekFrom::End(MAX_TOTAL_DECOMPRESSED_BYTES as i64))
            .unwrap();
        f.write_all(b"x").unwrap();
        drop(f);

        let err = super::super::import::check_file_size_bounded(&big.to_string_lossy())
            .expect_err("a file above the total cap must be rejected from metadata");
        assert!(err.contains("제한을 초과했습니다"), "unexpected: {err}");

        let small = dir.join("small.bin");
        fs::write(&small, b"hello").unwrap();
        super::super::import::check_file_size_bounded(&small.to_string_lossy())
            .expect("a small file must pass the gate");

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extract_zip_prefix_enforces_streamed_caps() {
        let dir = temp_dir("extract");
        let zip_bytes = make_zip(&[("prefix/a.txt", 4096)]);
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes[..])).unwrap();

        // Same archive succeeds with a generous budget…
        let mut generous = DecompressionBudget::with_limits(8192, 10_000);
        let (success, _, errors) =
            extract_zip_prefix(&mut archive, "prefix", &dir, "skip", &mut generous).unwrap();
        assert_eq!(success, 1);
        assert!(errors.is_empty());

        // …and is rejected under a per-entry cap, leaving no partial file.
        let dir2 = dir.join("second");
        let mut archive = zip::ZipArchive::new(Cursor::new(&zip_bytes[..])).unwrap();
        let mut tight = DecompressionBudget::with_limits(1024, 10_000);
        let err = extract_zip_prefix(&mut archive, "prefix", &dir2, "skip", &mut tight)
            .expect_err("4096-byte entry must exceed the 1024 per-entry cap");
        assert!(err.contains("per-entry limit"), "unexpected: {err}");
        assert!(
            !dir2.join("a.txt").exists(),
            "partial extraction must be removed on cap failure"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn export_path_guard_accepts_a_file_inside_an_existing_folder() {
        use crate::mcp::builtin::utils::display_workspace_path;

        let dir = temp_dir("export-guard");
        let name = "libragent-backup.libragent-migration";
        let result = validate_export_output_path(&dir.join(name).to_string_lossy())
            .expect("a file inside an existing folder must be accepted");

        // The returned path is the canonical folder plus the file name.
        let expected = fs::canonicalize(&dir).unwrap().join(name);
        assert_eq!(
            display_workspace_path(&result),
            display_workspace_path(&expected)
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn export_path_guard_rejects_a_missing_folder() {
        let dir = temp_dir("export-guard");
        let target = dir.join("no-such-folder").join("backup.zip");
        let err = validate_export_output_path(&target.to_string_lossy())
            .expect_err("a path whose folder does not exist must be refused");
        assert!(
            err.contains("찾을 수 없거나"),
            "message must name the rule: {err}"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn export_path_guard_rejects_parent_dir_traversal() {
        let dir = temp_dir("export-guard");
        let target = dir.join("nested").join("..").join("backup.zip");
        let err = validate_export_output_path(&target.to_string_lossy())
            .expect_err("a path with a .. component must be refused");
        assert!(
            err.contains("상위 폴더"),
            "message must name the rule: {err}"
        );

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn export_path_guard_rejects_a_symlink_leaving_the_chosen_folder() {
        let dir = temp_dir("export-guard");
        let outside = temp_dir("export-guard-outside");
        let real = outside.join("real.zip");
        fs::write(&real, b"payload").unwrap();
        let link = dir.join("escape.zip");

        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(&real, &link);
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&real, &link);

        if created.is_ok() {
            let err = validate_export_output_path(&link.to_string_lossy())
                .expect_err("a symlink leading out of the chosen folder must be refused");
            assert!(
                err.contains("밖을 가리킵니다"),
                "message must name the rule: {err}"
            );
        } else {
            // A machine without the symlink privilege cannot create a link;
            // every other rule is covered by the tests above.
            eprintln!("skipped: cannot create a symlink on this machine");
        }
        fs::remove_file(&link).ok();

        fs::remove_dir_all(&dir).ok();
        fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn export_path_guard_rejects_a_folder_as_the_target() {
        let dir = temp_dir("export-guard");

        // An existing folder looks like a file name when no separator follows.
        let err = validate_export_output_path(&dir.to_string_lossy())
            .expect_err("an existing folder must be refused");
        assert!(err.contains("폴더입니다"), "unexpected: {err}");

        // A trailing separator hides the file name entirely.
        let trailing = format!(
            "{}{}no-such-folder{}backup.zip{}",
            dir.display(),
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        );
        let err = validate_export_output_path(&trailing)
            .expect_err("a path ending in a separator must be refused");
        assert!(
            err.contains("파일 이름까지어야"),
            "message must name the rule: {err}"
        );

        fs::remove_dir_all(&dir).ok();
    }
}
