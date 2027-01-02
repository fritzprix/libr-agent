//! `WorkspaceServer::handle_str_replace` file I/O, validation, and edit application.

use std::path::Path;

use serde_json::Value;
use tokio::fs;
use tokio::io::AsyncReadExt;

use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, not_found_error, ErrorCategory, SuccessHint, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::MCPResult;

use super::super::super::WorkspaceServer;
use super::super::utils::{format_file_diff, format_string_diff};
use super::matcher::{
    count_occurrences, find_whitespace_normalized_match, format_matched_lines_summary,
};
use super::similar::find_similar_block;

async fn read_validated_utf8_file(path: &Path) -> Result<String, String> {
    use crate::mcp::builtin::workspace::text_encoding::{decode_text_bytes, DecodedText};

    let max_size = crate::config::max_file_size();
    let metadata = fs::metadata(path)
        .await
        .map_err(|error| format!("Failed to read file metadata: {error}"))?;

    if metadata.len() > max_size as u64 {
        return Err(format!(
            "File size error: File exceeds the maximum allowed size of {max_size} bytes"
        ));
    }

    let file = fs::File::open(path)
        .await
        .map_err(|error| format!("Failed to open file: {error}"))?;

    let mut buffer = Vec::new();
    let read_limit = (max_size as u64).saturating_add(1);
    let bytes_read = file
        .take(read_limit)
        .read_to_end(&mut buffer)
        .await
        .map_err(|error| format!("Failed to read file: {error}"))?;

    if bytes_read > max_size {
        return Err(format!(
            "File size error: File exceeds the maximum allowed size of {max_size} bytes"
        ));
    }

    match decode_text_bytes(&buffer) {
        DecodedText::Binary => Err(
            "Failed to read file: content appears to be binary (embedded null bytes)".to_string(),
        ),
        DecodedText::Text { text, .. } => Ok(text),
    }
}

impl WorkspaceServer {
    pub async fn handle_str_replace(
        &self,
        args: Value,
        session_id: Option<String>,
    ) -> Result<MCPResult, String> {
        let replace_all = match read_bool_arg(&args, "replace_all", false, ToolGroup::Workspace) {
            Ok(arg) => arg,
            Err(result) => return Ok(result),
        };

        let result = self
            .handle_str_replace_inner(args, session_id, replace_all.value)
            .await?;
        Ok(replace_all.annotate(result))
    }

    async fn handle_str_replace_inner(
        &self,
        args: Value,
        session_id: Option<String>,
        replace_all: bool,
    ) -> Result<MCPResult, String> {
        let path_str = match args.get("path").and_then(|value| value.as_str()) {
            Some(path) if !path.trim().is_empty() => path.trim(),
            Some(_) => {
                return Ok(guided_error(
                    ErrorCategory::InvalidInput,
                    "Path parameter cannot be empty",
                    ToolGroup::Workspace,
                )
                .guidance(vec![
                    "Provide a file path (relative paths resolve from the workspace)".to_string(),
                ])
                .to_mcp_result());
            }
            None => return Ok(missing_param_error("path", ToolGroup::Workspace)),
        };

        if crate::mcp::builtin::utils::has_parent_traversal(path_str) {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                "Path traversal patterns (..) are not allowed",
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Use a normal file path without '..' traversal segments".to_string(),
            ])
            .to_mcp_result());
        }

        let old_string = match args.get("old_string").and_then(|value| value.as_str()) {
            Some(value) if !value.is_empty() => value,
            Some(_) => {
                return Ok(guided_error(
                    ErrorCategory::InvalidInput,
                    "Parameter 'old_string' cannot be empty",
                    ToolGroup::Workspace,
                )
                .guidance(vec![
                    "Provide the exact text CURRENTLY in the file, copied from a fresh workspace__readFile"
                        .to_string(),
                    "Do not reuse text from an earlier successful edit — that value is no longer on disk"
                        .to_string(),
                ])
                .to_mcp_result());
            }
            None => return Ok(missing_param_error("old_string", ToolGroup::Workspace)),
        };

        let new_string = match args.get("new_string").and_then(|value| value.as_str()) {
            Some(value) => value,
            None => return Ok(missing_param_error("new_string", ToolGroup::Workspace)),
        };

        let target_session_id = session_id
            .clone()
            .unwrap_or_else(|| self.session_id.clone());

        let safe_path = match self
            .validate_write_path_with_teamwork_access(path_str, Some(target_session_id.clone()))
            .await
        {
            Ok(path) => path,
            Err(error) => {
                return Ok(guided_error(
                    ErrorCategory::PermissionDenied,
                    format!("Path validation failed: {error}"),
                    ToolGroup::Workspace,
                )
                .guidance(
                    self.path_failure_guidance(
                        &error,
                        path_str,
                        &target_session_id,
                        vec![
                            "Verify the target path is not a protected location".to_string(),
                            "Use workspace__listDirectory to see available paths".to_string(),
                        ],
                    )
                    .await,
                )
                .to_mcp_result());
            }
        };

        if let Err(error) = self
            .sync_attach_before_host_read(&safe_path, session_id.as_deref())
            .await
        {
            return Ok(guided_error(
                ErrorCategory::OperationFailed,
                format!("Failed to sync attached container file before edit: {error}"),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Verify the Harbor/Docker container is still running".to_string(),
                "Retry after confirming docker exec works".to_string(),
            ])
            .to_mcp_result());
        }

        if !safe_path.exists() {
            return Ok(not_found_error("file", path_str, ToolGroup::Workspace));
        }

        let original_content = match read_validated_utf8_file(&safe_path).await {
            Ok(content) => content,
            Err(error) => {
                return Ok(
                    guided_error(ErrorCategory::InvalidInput, error, ToolGroup::Workspace)
                        .to_mcp_result(),
                );
            }
        };

        // #3742: LF-only `old_string` against a CRLF file. The file is read
        // with on-disk line endings preserved, so an LF needle never matches
        // CRLF content. Retry — only when the exact match returned 0 — with
        // the needle's `\n` converted to `\r\n` and the replacement's line
        // endings normalized (never `\r\r\n`), so the file keeps CRLF on
        // disk. Exact LF matches must keep matching verbatim (mixed-ending
        // files), so the converted needles are built solely as a fallback.
        // The error path below keeps using the user's `old_string`: the
        // whitespace-normalized matcher already tolerates line-ending
        // differences.
        let mut occurrences = count_occurrences(&original_content, old_string);
        let effective_old_string;
        let effective_new_string;
        let (old_match, new_match): (&str, &str) = if occurrences == 0
            && original_content.contains("\r\n")
            && old_string.contains('\n')
            && !old_string.contains("\r\n")
        {
            effective_old_string = old_string.replace('\n', "\r\n");
            effective_new_string = new_string.replace("\r\n", "\n").replace('\n', "\r\n");
            occurrences = count_occurrences(&original_content, &effective_old_string);
            (&effective_old_string, &effective_new_string)
        } else {
            (old_string, new_string)
        };

        if occurrences == 0 {
            let closest_match = find_whitespace_normalized_match(&original_content, old_string);
            // The similar-block scan is CPU-bound; keep it off the async
            // worker thread (#3117 review G1.1).
            let similar_block = if closest_match.is_none() {
                let content = original_content.clone();
                let needle = old_string.to_string();
                tokio::task::spawn_blocking(move || find_similar_block(&content, &needle))
                    .await
                    .unwrap_or_default()
            } else {
                None
            };
            let (error_msg, guidance) = if let Some(m) = closest_match {
                (
                    format!(
                        "old_string was not found in '{path_str}'. A matching block with different whitespace/indentation was found at lines {}-{} (see guidance below).",
                        m.start_line, m.end_line
                    ),
                    vec![
                        format!(
                            "Closest match in file (lines {}-{}):\n```\n{}\n```",
                            m.start_line, m.end_line, m.exact_text
                        ),
                        "Copy the exact snippet above into old_string to apply your edit immediately.".to_string(),
                        "Check whitespace, indentation, and line endings — matching is exact.".to_string(),
                    ],
                )
            } else if let Some(block) = similar_block {
                let truncation_note = if block.truncated {
                    " (snippet truncated — read the file for the full block)"
                } else {
                    ""
                };
                (
                    format!(
                        "old_string was not found in '{path_str}'. The closest similar block is at lines {}-{} (it differs by content, not only whitespace; see guidance below).",
                        block.start_line, block.end_line
                    ),
                    vec![
                        format!(
                            "Closest similar block in file (lines {}-{}){}:\n```\n{}\n```",
                            block.start_line, block.end_line, truncation_note, block.exact_text
                        ),
                        "If this is the block you meant, copy the exact snippet above into old_string to apply your edit immediately.".to_string(),
                        "Otherwise use workspace__readFile on the target path and copy the exact text CURRENTLY in the file — the file has changed since your last read".to_string(),
                        "Do not reuse old_string from an earlier successful edit — that text is no longer on disk".to_string(),
                    ],
                )
            } else {
                (
                    format!("old_string was not found in '{path_str}'"),
                    vec![
                        "Use workspace__readFile on the target path and copy the exact text CURRENTLY in the file"
                            .to_string(),
                        "Do not reuse old_string from an earlier successful edit — that text is no longer on disk"
                            .to_string(),
                        "Check whitespace, indentation, and line endings — matching is exact".to_string(),
                        "For larger structural edits, split the change into smaller unique old_string values"
                            .to_string(),
                    ],
                )
            };

            return Ok(
                guided_error(ErrorCategory::InvalidInput, error_msg, ToolGroup::Workspace)
                    .guidance(guidance)
                    .to_mcp_result(),
            );
        }

        if !replace_all && occurrences > 1 {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "old_string matched {occurrences} times in '{path_str}'. Set replace_all=true to replace every occurrence, or provide a more specific old_string from the current file contents."
                ),
                ToolGroup::Workspace,
            )
            .guidance(vec![
                "Include more surrounding context from the current file so only one match remains"
                    .to_string(),
                "Or pass \"replace_all\": true when every occurrence should change".to_string(),
            ])
            .to_mcp_result());
        }

        let new_content = if replace_all {
            original_content.replace(old_match, new_match)
        } else {
            original_content.replacen(old_match, new_match, 1)
        };

        if new_content.len() > crate::config::max_file_size() {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "Replacement would exceed the maximum allowed file size of {} bytes",
                    crate::config::max_file_size()
                ),
                ToolGroup::Workspace,
            )
            .to_mcp_result());
        }

        if let Err(error) = fs::write(&safe_path, &new_content).await {
            return Ok(guided_error(
                ErrorCategory::InternalError,
                format!("Failed to write file: {error}"),
                ToolGroup::Workspace,
            )
            .to_mcp_result());
        }

        if let Err(sync_error) = self
            .sync_attach_after_host_write(&safe_path, session_id.as_deref())
            .await
        {
            return Ok(guided_error(
                ErrorCategory::OperationFailed,
                format!(
                    "File was updated locally but failed to sync into the attached container: {sync_error}"
                ),
                ToolGroup::Workspace,
            )
            .to_mcp_result());
        }

        let replacements = if replace_all { occurrences } else { 1 };
        let line_info = format_matched_lines_summary(&original_content, old_match, replace_all);
        let string_diff =
            format_string_diff(&[(old_match.to_string(), new_match.to_string())], path_str);
        let diff_output = format_file_diff(&original_content, &new_content, path_str);
        let message = format!(
            "Replaced {replacements} occurrence(s) {line_info}in '{path_str}'.\n\n{string_diff}"
        );

        // Diff in the body is enough — do not burn tokens on a re-read follow-up.
        // structured_content powers the chat UI diff viewer (not re-sent to the LLM as tools).
        Ok(
            SuccessHint::new(message, vec![]).to_mcp_result_with_data(Some(serde_json::json!({
                "path": path_str,
                "replacements": replacements,
                "unified_diff": diff_output,
            }))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::read_validated_utf8_file;
    use crate::mcp::builtin::error_guidance::SuccessHint;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn success_result_includes_str_replace_structured_content() {
        let structured = serde_json::json!({
            "path": "src/main.rs",
            "replacements": 2,
            "unified_diff": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n",
        });
        let result = SuccessHint::new("Replaced 2 occurrence(s)".to_string(), vec![])
            .to_mcp_result_with_data(Some(structured.clone()));

        let data = result
            .structured_content
            .expect("strReplace success should include structured_content");
        assert_eq!(
            data.get("path").and_then(|v| v.as_str()),
            Some("src/main.rs")
        );
        assert_eq!(data.get("replacements").and_then(|v| v.as_u64()), Some(2));
        assert!(data
            .get("unified_diff")
            .and_then(|v| v.as_str())
            .is_some_and(|diff| diff.contains("-old") && diff.contains("+new")));
        assert_eq!(result.is_error, Some(false));
    }

    #[tokio::test]
    async fn read_validated_utf8_file_rejects_binary() {
        let mut file = NamedTempFile::new().expect("temp file");
        file.write_all(&[b'a', 0x00, b'b']).expect("write bytes");
        file.flush().expect("flush bytes");
        let error = read_validated_utf8_file(file.path())
            .await
            .expect_err("binary should fail");
        assert!(error.contains("binary"), "{error}");
    }
}
