pub mod env;
pub mod fs;
pub mod json;
pub mod keep_awake;
pub mod pagination;
pub mod permissions;
pub mod platform;
pub mod powershell_encoding;
pub mod powershell_exit;
pub mod process;
pub mod security;
pub mod session_id;
#[cfg(any(unix, windows))]
pub mod shell_runtime;
pub mod sqlite;
pub mod terminal;
#[cfg(windows)]
pub mod windows_path_discovery;
#[cfg(windows)]
pub mod windows_registry_path;

/// Safely truncates a string to a maximum number of characters.
/// If truncated, adds an ellipsis (...) to the end.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    let truncated = safe_truncate(s, max_chars);
    if truncated.len() < s.len() {
        format!("{}...", truncated)
    } else {
        s.to_string()
    }
}

/// Safely slices a string to a maximum number of characters without panicking.
/// Returns a slice of the original string.
pub fn safe_truncate(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}
