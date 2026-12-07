use super::super::utils::{
    format_file_content_preview, format_preview_line, initial_prefix_hash_state,
};
use std::collections::VecDeque;
use std::io::BufRead;
use std::path::Path;

pub(super) struct AppendPreview {
    pub(super) total_lines: usize,
    pub(super) total_size_bytes: u64,
    pub(super) shown_lines: usize,
    pub(super) preview_was_truncated: bool,
    pub(super) display_lines: String,
}

pub(super) fn read_back_append_preview(
    safe_path: &Path,
    max_display_lines: usize,
    max_display_bytes: usize,
) -> Result<AppendPreview, String> {
    let total_size_bytes = std::fs::metadata(safe_path)
        .map_err(|e| format!("failed to stat updated file: {e}"))?
        .len();
    let file = std::fs::File::open(safe_path).map_err(|e| e.to_string())?;
    let reader = std::io::BufReader::new(file);

    let mut prefix_state = initial_prefix_hash_state();
    let mut total_lines = 0usize;
    let mut preview_bytes = 0usize;
    let mut tail_lines = VecDeque::new();

    for line_result in reader.lines() {
        let line = line_result.map_err(|e| {
            if e.kind() == std::io::ErrorKind::InvalidData {
                "Content appears to be binary or contains invalid UTF-8 characters".to_string()
            } else {
                e.to_string()
            }
        })?;

        total_lines += 1;
        let preview_line = format_preview_line(total_lines, &line, &mut prefix_state);
        preview_bytes += preview_line.len() + 1;
        tail_lines.push_back(preview_line);

        while tail_lines.len() > max_display_lines
            || (preview_bytes > max_display_bytes && tail_lines.len() > 1)
        {
            if let Some(removed) = tail_lines.pop_front() {
                preview_bytes = preview_bytes.saturating_sub(removed.len() + 1);
            }
        }
    }

    let shown_lines = tail_lines.len();
    let preview_was_truncated =
        total_lines > shown_lines || total_size_bytes > max_display_bytes as u64;

    Ok(AppendPreview {
        total_lines,
        total_size_bytes,
        shown_lines,
        preview_was_truncated,
        display_lines: tail_lines.into_iter().collect::<Vec<_>>().join("\n"),
    })
}

/// Truncate in-memory content for post-write previews; returns (body, was_truncated).
pub(super) fn truncated_content_preview(
    content: &str,
    max_display_lines: usize,
    max_display_bytes: usize,
) -> (String, bool) {
    let content_lines: Vec<&str> = content.lines().collect();
    let is_truncated = content_lines.len() > max_display_lines || content.len() > max_display_bytes;

    if !is_truncated {
        return (format_file_content_preview(content), false);
    }

    let truncated: Vec<&str> = if content.len() > max_display_bytes {
        let truncated_bytes = &content[..max_display_bytes.min(content.len())];
        truncated_bytes.lines().take(max_display_lines).collect()
    } else {
        content_lines
            .iter()
            .take(max_display_lines)
            .copied()
            .collect()
    };
    let partial = truncated.join("\n");
    (
        format!(
            "{}\n\n... (truncated: showing first {} of {} lines)",
            format_file_content_preview(&partial),
            truncated.len(),
            content_lines.len(),
        ),
        true,
    )
}
