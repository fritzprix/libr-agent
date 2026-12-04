use std::path::{Path, PathBuf};

/// Maximum numeric suffix attempts when `mode=create` hits an existing path.
const MAX_CREATE_PATH_SUFFIX: u32 = 99;

pub(super) struct UniqueCreatePath {
    /// Absolute (validated) path to write.
    pub(super) safe_path: PathBuf,
    /// Agent-facing path string (same style as the request).
    pub(super) display_path: String,
    /// True when the requested path already existed and a suffix was allocated.
    pub(super) path_adjusted: bool,
    /// Suffix number used when adjusted (e.g. 1 for `file-1.md`).
    pub(super) suffix: Option<u32>,
}

/// Append `-{n}` before the extension (or at the end for extensionless / bare dotfiles).
///
/// Examples: `report.md` → `report-1.md`, `.gitignore` → `.gitignore-1`, `README` → `README-1`.
fn add_numeric_suffix_to_filename(file_name: &str, n: u32) -> String {
    if file_name.is_empty() {
        return format!("file-{n}");
    }

    // Bare dotfiles (".env", ".gitignore") have no real extension — append after the name.
    if file_name.starts_with('.') && !file_name[1..].contains('.') {
        return format!("{file_name}-{n}");
    }

    match file_name.rfind('.') {
        Some(dot) if dot > 0 => {
            format!("{}-{n}.{}", &file_name[..dot], &file_name[dot + 1..])
        }
        _ => format!("{file_name}-{n}"),
    }
}

/// Replace only the final path segment of `path_str`, preserving the original separator style.
fn sibling_display_path(path_str: &str, new_file_name: &str) -> String {
    match path_str.rfind(['/', '\\']) {
        Some(idx) => format!("{}{}", &path_str[..=idx], new_file_name),
        None => new_file_name.to_string(),
    }
}

/// For `mode=create`, keep the existing file and allocate `stem-N.ext` when needed.
pub(super) fn allocate_unique_create_path(
    requested_path_str: &str,
    safe_path: &Path,
) -> Result<UniqueCreatePath, String> {
    if !safe_path.exists() {
        return Ok(UniqueCreatePath {
            safe_path: safe_path.to_path_buf(),
            display_path: requested_path_str.to_string(),
            path_adjusted: false,
            suffix: None,
        });
    }

    let parent = safe_path.parent().unwrap_or_else(|| Path::new("."));
    let original_name = safe_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");

    for n in 1..=MAX_CREATE_PATH_SUFFIX {
        let candidate_name = add_numeric_suffix_to_filename(original_name, n);
        let candidate_safe = parent.join(&candidate_name);
        if !candidate_safe.exists() {
            return Ok(UniqueCreatePath {
                safe_path: candidate_safe,
                display_path: sibling_display_path(requested_path_str, &candidate_name),
                path_adjusted: true,
                suffix: Some(n),
            });
        }
    }

    Err(format!(
        "Could not allocate a unique path for '{}': tried suffixes -1 through -{MAX_CREATE_PATH_SUFFIX} and all candidates already exist",
        requested_path_str
    ))
}
