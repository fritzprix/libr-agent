use super::super::utils::{compute_file_diff, format_file_size};
use super::preview::{truncated_content_preview, AppendPreview};
use crate::mcp::builtin::error_guidance::{
    guided_error, permission_denied_error, ErrorCategory, SuccessHint, ToolGroup,
};
use crate::mcp::builtin::workspace::edit_mode::{
    write_file_anchor_preview_note, write_file_post_write_anchor_heading, LINE_ANCHORS_ENABLED,
    PRIMARY_EDIT_TOOL,
};
use crate::mcp::types::MCPResult;
use crate::services::secure_file_manager::PARENT_IS_FILE_MARKER;
use serde_json::json;
use std::path::Path;
use tracing::error;

/// Soft-guard: prefer targeted edits when overwriting a file at least this many lines.
const OVERWRITE_SOFT_GUARD_MIN_LINES: usize = 40;

pub(super) struct WriteSuccessContext<'a> {
    pub(super) mode: &'a str,
    pub(super) content: &'a str,
    pub(super) old_content: &'a str,
    pub(super) requested_path_str: &'a str,
    pub(super) requested_path_existed: bool,
    pub(super) write_display_path: &'a str,
    pub(super) write_safe_path: &'a Path,
    pub(super) path_adjusted: bool,
    pub(super) create_suffix: Option<u32>,
    pub(super) file_exists_at_write_path: bool,
    pub(super) append_preview: Option<&'a AppendPreview>,
    pub(super) max_display_lines: usize,
    pub(super) max_display_bytes: usize,
}

pub(super) fn format_write_success(ctx: WriteSuccessContext<'_>) -> MCPResult {
    let WriteSuccessContext {
        mode,
        content,
        old_content,
        requested_path_str,
        requested_path_existed,
        write_display_path,
        write_safe_path,
        path_adjusted,
        create_suffix,
        file_exists_at_write_path,
        append_preview,
        max_display_lines,
        max_display_bytes,
    } = ctx;

    let new_lines = content.lines().count();
    let new_bytes = content.len();
    let previous_lines = if file_exists_at_write_path && mode == "overwrite" {
        old_content.lines().count()
    } else {
        0
    };
    let previous_bytes = if file_exists_at_write_path && mode == "overwrite" {
        old_content.len()
    } else {
        0
    };

    let total_lines = append_preview
        .map(|preview| preview.total_lines)
        .unwrap_or(new_lines);
    let total_size_str = format_file_size(
        append_preview
            .map(|preview| preview.total_size_bytes)
            .unwrap_or(new_bytes as u64),
    );
    let appended_lines = new_lines;
    let appended_size_str = format_file_size(new_bytes as u64);

    let overwrite_diff = if file_exists_at_write_path && mode == "overwrite" {
        Some(compute_file_diff(old_content, content, write_display_path))
    } else {
        None
    };

    let action = if path_adjusted {
        "created_alternate_path"
    } else if mode == "append" {
        "appended"
    } else if file_exists_at_write_path && mode == "overwrite" {
        "overwritten"
    } else {
        "created"
    };

    let message_header = if path_adjusted {
        "**⚠️ New File Created at Alternate Path (requested path already existed)**"
    } else {
        match (file_exists_at_write_path, mode) {
            (true, "append") => "**✅ Content Appended Successfully**",
            (true, "overwrite") => "**✅ File Overwritten Successfully**",
            _ => "**✅ New File Created Successfully**",
        }
    };

    let mut message = format!("{message_header}\n\n");

    if path_adjusted {
        message.push_str(&format!(
            "**What happened:** `mode` was `\"create\"` (default), but `{}` already existed.\n\
             To avoid discarding your generated content and overwriting the existing file, \
             the write was redirected to a new sibling path.\n\n\
             **Requested path (unchanged):** `{}`\n\
             **Actually written to:** `{}`\n\
             **Total Size:** {}\n\
             **Total Lines:** {}\n\n\
             Subsequent reads, edits, or shell commands on `{}` still use the previous file. Use `{}` for this new content.\n\n\
             **Correct usage reminder:**\n\
             - To **replace** an existing file: `writeFile` with `\"mode\": \"overwrite\"`\n\
             - To **add to the end** of an existing file: `\"mode\": \"append\"`\n\
             - To **edit parts** of an existing file: use `{}` (not another `writeFile` create)\n\
             - To **create a new file** when unsure the path is free: pick a unique name, or accept this auto-suffix behavior\n\n",
            requested_path_str,
            requested_path_str,
            write_display_path,
            total_size_str,
            total_lines,
            requested_path_str,
            write_display_path,
            PRIMARY_EDIT_TOOL,
        ));
    } else {
        message.push_str(&format!(
            "**File:** `{}`\n**Total Size:** {}\n**Total Lines:** {}\n\n",
            write_display_path, total_size_str, total_lines
        ));
    }

    if mode == "append" {
        message.push_str(&format!(
            "**Appended:** {}, {} line(s)\n**Note:** Append is verbatim; prefix content with `\\n` when adding after an existing line.\n\n",
            appended_size_str, appended_lines
        ));
    }

    let mut preview_was_truncated = false;
    if let Some(diff) = overwrite_diff.as_ref() {
        message.push_str(&diff.text);
        if LINE_ANCHORS_ENABLED {
            let (preview_body, truncated) =
                truncated_content_preview(content, max_display_lines, max_display_bytes);
            preview_was_truncated = truncated;
            message.push_str(&format!(
                "{}{}```\n{}\n```\n",
                write_file_post_write_anchor_heading(),
                write_file_anchor_preview_note(),
                preview_body
            ));
        }
    } else if let Some(preview) = append_preview {
        preview_was_truncated = preview.preview_was_truncated;
        let display_lines = if preview.preview_was_truncated {
            format!(
                "{}\n\n... (truncated: showing last {} of {} lines, including the appended tail)",
                preview.display_lines, preview.shown_lines, preview.total_lines,
            )
        } else {
            preview.display_lines.clone()
        };
        message.push_str(write_file_anchor_preview_note());
        message.push_str(&format!("```\n{}\n```\n", display_lines));
    } else if LINE_ANCHORS_ENABLED {
        // create (and overwrite-of-missing): anchor preview only when needed for workspace__editFile
        let (preview_body, truncated) =
            truncated_content_preview(content, max_display_lines, max_display_bytes);
        preview_was_truncated = truncated;
        message.push_str(write_file_anchor_preview_note());
        message.push_str(&format!("```\n{}\n```\n", preview_body));
    }

    let mut next_steps = Vec::new();
    if path_adjusted {
        next_steps.push(format!(
            "Written path: \"{}\" — requested \"{}\" was not modified. Continue with \"{}\" for subsequent operations.",
            write_display_path, requested_path_str, write_display_path
        ));
        next_steps.push(format!(
            "To replace \"{}\", call workspace__writeFile with \"mode\": \"overwrite\". To edit in place, use {} or mode=\"append\".",
            requested_path_str, PRIMARY_EDIT_TOOL
        ));
    }

    if preview_was_truncated {
        next_steps.push(format!(
            "Preview truncated; full file has {} line(s) at \"{}\".",
            total_lines, write_display_path
        ));
    }

    if file_exists_at_write_path
        && mode == "overwrite"
        && previous_lines >= OVERWRITE_SOFT_GUARD_MIN_LINES
    {
        next_steps.push(format!(
            "mode=\"overwrite\" replaced the entire file ({}+ lines); partial line edits are handled by {}, not overwrite.",
            OVERWRITE_SOFT_GUARD_MIN_LINES, PRIMARY_EDIT_TOOL
        ));
    }

    let hint = SuccessHint::new(message, next_steps);

    let absolute_path = crate::mcp::builtin::utils::display_workspace_path(
        &write_safe_path
            .canonicalize()
            .unwrap_or_else(|_| write_safe_path.to_path_buf()),
    );

    let mut structured = json!({
        "path": write_display_path,
        "absolute_path": absolute_path,
        "requested_path": requested_path_str,
        "path_adjusted": path_adjusted,
        "suffix": create_suffix,
        "mode": mode,
        "action": action,
        "bytes_written": new_bytes,
        "lines": total_lines,
        "file_exists_before": file_exists_at_write_path,
        "requested_path_existed": requested_path_existed
    });

    if let Some(diff) = overwrite_diff.as_ref() {
        structured["changes"] = json!({
            "previous_lines": previous_lines,
            "previous_bytes": previous_bytes,
            "new_lines": new_lines,
            "new_bytes": new_bytes,
            "lines_added": diff.stats.lines_added,
            "lines_removed": diff.stats.lines_removed,
        });
        structured["unified_diff"] = json!(diff.text);
    }

    hint.to_mcp_result_with_data(Some(structured))
}

pub(super) fn format_write_error(write_display_path: &str, err: String) -> MCPResult {
    error!("Failed to write file {}: {}", write_display_path, err);
    let is_permission = err.contains("Permission denied") || err.contains("permission");
    if is_permission {
        permission_denied_error(write_display_path, ToolGroup::Workspace)
    } else {
        let guidance = if err.contains(PARENT_IS_FILE_MARKER) {
            vec![
                "Choose a different path, or check the existing file with workspace__listDirectory"
                    .to_string(),
            ]
        } else {
            vec![
                "Check that the directory exists with workspace__listDirectory".to_string(),
                "Verify you have write permissions".to_string(),
                "Ensure the path is valid and within allowed directories".to_string(),
            ]
        };
        guided_error(ErrorCategory::OperationFailed, err, ToolGroup::Workspace)
            .guidance(guidance)
            .to_mcp_result()
    }
}
