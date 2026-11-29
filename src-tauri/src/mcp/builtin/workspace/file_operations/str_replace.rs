use super::super::WorkspaceServer;
use super::utils::{format_file_diff, format_string_diff};
use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, not_found_error, ErrorCategory, SuccessHint, ToolGroup,
};
use crate::mcp::builtin::utils::read_bool_arg;
use crate::mcp::types::MCPResult;
use serde_json::Value;
use std::path::Path;
use tokio::fs;
use tokio::io::AsyncReadExt;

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

fn count_occurrences(content: &str, needle: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }

    content.match_indices(needle).count()
}

fn format_matched_lines_summary(content: &str, needle: &str, replace_all: bool) -> String {
    let needle_line_span = needle.lines().count().max(1);
    let mut start_lines = Vec::new();
    let mut current_line = 1;
    let mut last_offset = 0;

    for (byte_offset, _) in content.match_indices(needle) {
        current_line += content[last_offset..byte_offset]
            .chars()
            .filter(|&c| c == '\n')
            .count();
        start_lines.push(current_line);
        last_offset = byte_offset;
        if !replace_all {
            break;
        }
    }

    if start_lines.is_empty() {
        return String::new();
    }

    start_lines.dedup();

    if start_lines.len() == 1 {
        let start = start_lines[0];
        if needle_line_span > 1 {
            format!("on lines {}-{} ", start, start + needle_line_span - 1)
        } else {
            format!("on line {} ", start)
        }
    } else if start_lines.len() <= 5 {
        let formatted = start_lines
            .iter()
            .map(|l| {
                if needle_line_span > 1 {
                    format!("{}-{}", l, l + needle_line_span - 1)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("on lines {} ", formatted)
    } else {
        let first_five = start_lines[..5]
            .iter()
            .map(|l| {
                if needle_line_span > 1 {
                    format!("{}-{}", l, l + needle_line_span - 1)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "on lines {} (and {} more) ",
            first_five,
            start_lines.len() - 5
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WhitespaceNormalizedMatch {
    pub start_line: usize,
    pub end_line: usize,
    pub exact_text: String,
}

pub(crate) fn find_whitespace_normalized_match(
    content: &str,
    needle: &str,
) -> Option<WhitespaceNormalizedMatch> {
    if needle.trim().is_empty() || content.is_empty() {
        return None;
    }

    let raw_needle_lines: Vec<&str> = needle.lines().collect();
    if raw_needle_lines.is_empty() {
        return None;
    }

    let first_non_empty = raw_needle_lines.iter().position(|l| !l.trim().is_empty())?;
    let last_non_empty = raw_needle_lines
        .iter()
        .rposition(|l| !l.trim().is_empty())?;

    let trimmed_needle: Vec<&str> = raw_needle_lines[first_non_empty..=last_non_empty]
        .iter()
        .map(|l| l.trim())
        .collect();
    let window_len = trimmed_needle.len();

    let content_lines: Vec<&str> = content.lines().collect();
    if content_lines.len() < window_len {
        return None;
    }

    let trimmed_content_lines: Vec<&str> = content_lines.iter().map(|l| l.trim()).collect();

    let mut matches = Vec::new();
    for i in 0..=content_lines.len() - window_len {
        if trimmed_content_lines[i..i + window_len] == trimmed_needle[..] {
            matches.push(i);
            if matches.len() > 1 {
                // Ambiguous match across multiple locations — do not guess
                return None;
            }
        }
    }

    if matches.len() == 1 {
        let start_idx = matches[0];
        let end_idx = start_idx + window_len;

        // Slice exact on-disk text using line start byte offsets (preserving CRLF/LF)
        let line_starts = line_start_offsets(content);

        let start_byte = line_starts[start_idx];
        let needle_has_trailing_newline = needle.ends_with('\n');
        let end_byte = if needle_has_trailing_newline {
            if end_idx < line_starts.len() {
                line_starts[end_idx]
            } else {
                content.len()
            }
        } else {
            let last_line_start = line_starts[end_idx - 1];
            let last_line_len = content_lines[end_idx - 1].len();
            last_line_start + last_line_len
        };

        let exact_text = content[start_byte..end_byte].to_string();
        Some(WhitespaceNormalizedMatch {
            start_line: start_idx + 1,
            end_line: end_idx,
            exact_text,
        })
    } else {
        None
    }
}

/// Byte offset of every line start in `content` (entry `i` = byte offset of
/// line `i`). Shared by the whitespace-normalized and similar-block matchers
/// to slice exact on-disk text, preserving CRLF/LF.
fn line_start_offsets(content: &str) -> Vec<usize> {
    let mut line_starts = Vec::with_capacity(content.lines().count() + 1);
    line_starts.push(0);
    for (pos, b) in content.bytes().enumerate() {
        if b == b'\n' {
            line_starts.push(pos + 1);
        }
    }
    line_starts
}

/// Maximum bytes of on-disk text attached to a not-found error as a
/// closest-similar snippet, so the error stays small (#3117).
const SIMILAR_SNIPPET_MAX_BYTES: usize = 2000;

/// Minimum average per-line similarity for a candidate block to be shown.
const SIMILAR_BLOCK_MIN_SCORE: f32 = 0.5;

/// If the runner-up window scores within this margin of the best window, the
/// result is ambiguous and no block is shown — the caller keeps the generic
/// recovery text.
const SIMILAR_BLOCK_AMBIGUITY_MARGIN: f32 = 0.05;

/// Upper bound on content lines the similar-block scan will read. Past this
/// the search is skipped and the caller keeps the generic recovery text, so
/// a failed edit on a huge file never blocks (#3117 review G1.1).
const SIMILAR_SEARCH_MAX_CONTENT_LINES: usize = 20_000;

/// Upper bound on scored line pairs per similar-block search (candidate
/// windows × window height). Bounds the scan work regardless of how the file
/// and needle line counts trade off (#3117 review G1.1).
const SIMILAR_SEARCH_MAX_SCORED_LINES: usize = 100_000;

/// Precomputed character-bigram multiset of one trimmed line, so the scan
/// allocates once per line instead of once per scored line pair.
struct LineBigrams<'a> {
    text: &'a str,
    counts: std::collections::HashMap<(char, char), u32>,
    len: usize,
}

fn line_bigrams(line: &str) -> LineBigrams<'_> {
    let mut counts: std::collections::HashMap<(char, char), u32> = std::collections::HashMap::new();
    for bg in line.chars().zip(line.chars().skip(1)) {
        *counts.entry(bg).or_insert(0) += 1;
    }
    let len = counts.values().sum::<u32>() as usize;
    LineBigrams {
        text: line,
        counts,
        len,
    }
}

/// Character-bigram Dice similarity of two precomputed lines, in `[0, 1]`.
/// Cheap and tolerant of identifier renames (`ctypes.memmove` vs
/// `C.memmove`), which the whitespace-normalized matcher cannot reach.
fn bigram_similarity(a: &LineBigrams, b: &LineBigrams) -> f32 {
    if a.len == 0 || b.len == 0 {
        return if a.text == b.text { 1.0 } else { 0.0 };
    }
    let (small, large) = if a.counts.len() <= b.counts.len() {
        (&a.counts, &b.counts)
    } else {
        (&b.counts, &a.counts)
    };
    let mut common = 0u32;
    for (bg, &ca) in small {
        if let Some(&cb) = large.get(bg) {
            common += ca.min(cb);
        }
    }
    2.0 * common as f32 / (a.len + b.len) as f32
}

/// A bounded closest-similar block found in a file that does not contain the
/// needle at all, even after whitespace normalization (#3117).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SimilarBlock {
    pub start_line: usize,
    pub end_line: usize,
    pub exact_text: String,
    pub truncated: bool,
}

/// Line-similarity fallback for the not-found error: slide a window of the
/// needle's line count over the content and score each window by the average
/// per-line [`bigram_similarity`]. Returns the block only when one window is
/// clearly better than the runner-up; ties or near-ties return `None` so the
/// caller does not guess. The snippet is capped at
/// [`SIMILAR_SNIPPET_MAX_BYTES`] at a line boundary.
///
/// Cost bound (#3117 review G1.1): the scan runs only within
/// [`SIMILAR_SEARCH_MAX_CONTENT_LINES`] content lines and
/// [`SIMILAR_SEARCH_MAX_SCORED_LINES`] scored line pairs, and precomputes
/// each line's bigram multiset once — O(content + needle) allocations, and
/// O(1)-allocation per scored comparison past that.
pub(crate) fn find_similar_block(content: &str, needle: &str) -> Option<SimilarBlock> {
    if needle.trim().is_empty() || content.is_empty() {
        return None;
    }

    let raw_needle_lines: Vec<&str> = needle.lines().collect();
    let first_non_empty = raw_needle_lines.iter().position(|l| !l.trim().is_empty())?;
    let last_non_empty = raw_needle_lines
        .iter()
        .rposition(|l| !l.trim().is_empty())?;
    let needle_lines: Vec<&str> = raw_needle_lines[first_non_empty..=last_non_empty]
        .iter()
        .map(|l| l.trim())
        .collect();
    let window_len = needle_lines.len();

    let content_lines: Vec<&str> = content.lines().collect();
    if content_lines.len() < window_len {
        return None;
    }

    let windows = content_lines.len() - window_len + 1;
    if content_lines.len() > SIMILAR_SEARCH_MAX_CONTENT_LINES
        || windows.saturating_mul(window_len) > SIMILAR_SEARCH_MAX_SCORED_LINES
    {
        return None;
    }

    let needle_bigrams: Vec<LineBigrams> = needle_lines.iter().map(|l| line_bigrams(l)).collect();
    let content_bigrams: Vec<LineBigrams> = content_lines
        .iter()
        .map(|l| line_bigrams(l.trim()))
        .collect();

    let mut best: Option<(f32, usize)> = None;
    let mut runner_up: f32 = 0.0;
    for i in 0..windows {
        let mut score = 0.0f32;
        for j in 0..window_len {
            score += bigram_similarity(&needle_bigrams[j], &content_bigrams[i + j]);
        }
        score /= window_len as f32;
        match best {
            Some((best_score, _)) if score > best_score => {
                runner_up = best_score;
                best = Some((score, i));
            }
            Some(_) if score > runner_up => runner_up = score,
            Some(_) => {}
            None => best = Some((score, i)),
        }
    }
    let (best_score, start_idx) = best?;
    if best_score < SIMILAR_BLOCK_MIN_SCORE
        || runner_up >= best_score - SIMILAR_BLOCK_AMBIGUITY_MARGIN
    {
        return None;
    }

    let end_idx = start_idx + window_len;
    let line_starts = line_start_offsets(content);
    let start_byte = line_starts[start_idx];
    let last_line_start = line_starts[end_idx - 1];
    let end_byte = last_line_start + content_lines[end_idx - 1].len();
    let mut exact_text = content[start_byte..end_byte].to_string();
    let mut truncated = false;
    if exact_text.len() > SIMILAR_SNIPPET_MAX_BYTES {
        let mut cut = SIMILAR_SNIPPET_MAX_BYTES;
        while cut > 0 && !exact_text.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(newline) = exact_text[..cut].rfind('\n') {
            cut = newline;
        }
        exact_text.truncate(cut);
        truncated = true;
    }

    Some(SimilarBlock {
        start_line: start_idx + 1,
        end_line: end_idx,
        exact_text,
        truncated,
    })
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

        let occurrences = count_occurrences(&original_content, old_string);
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
            original_content.replace(old_string, new_string)
        } else {
            original_content.replacen(old_string, new_string, 1)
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
        let line_info = format_matched_lines_summary(&original_content, old_string, replace_all);
        let string_diff = format_string_diff(
            &[(old_string.to_string(), new_string.to_string())],
            path_str,
        );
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
    use super::{count_occurrences, read_validated_utf8_file};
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

    #[test]
    fn count_occurrences_handles_empty_needle() {
        assert_eq!(count_occurrences("abc", ""), 0);
    }

    #[test]
    fn count_occurrences_counts_non_overlapping_matches() {
        assert_eq!(count_occurrences("foo foo foo", "foo"), 3);
        assert_eq!(count_occurrences("aaa", "aa"), 1);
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

    #[test]
    fn find_whitespace_normalized_match_detects_indentation_difference() {
        let content = "fn main() {\n    let x = 1;\n    let y = 2;\n}\n";
        let needle = "  let x = 1;\n  let y = 2;";
        let matched = super::find_whitespace_normalized_match(content, needle)
            .expect("should find match differing only by indentation");
        assert_eq!(matched.start_line, 2);
        assert_eq!(matched.end_line, 3);
        assert_eq!(matched.exact_text, "    let x = 1;\n    let y = 2;");
    }

    #[test]
    fn find_whitespace_normalized_match_preserves_crlf_slice() {
        let content = "fn main() {\r\n    let x = 1;\r\n    let y = 2;\r\n}\r\n";
        let needle = "  let x = 1;\n  let y = 2;";
        let matched = super::find_whitespace_normalized_match(content, needle)
            .expect("should find match in CRLF file");
        assert_eq!(matched.start_line, 2);
        assert_eq!(matched.end_line, 3);
        assert_eq!(matched.exact_text, "    let x = 1;\r\n    let y = 2;");
        assert!(content.contains(&matched.exact_text));
    }

    #[test]
    fn find_whitespace_normalized_match_handles_tabs_vs_spaces() {
        let content = "fn main() {\n\tlet x = 1;\n\tlet y = 2;\n}\n";
        let needle = "    let x = 1;\n    let y = 2;";
        let matched = super::find_whitespace_normalized_match(content, needle)
            .expect("should find match across tabs and spaces");
        assert_eq!(matched.exact_text, "\tlet x = 1;\n\tlet y = 2;");
        assert!(content.contains(&matched.exact_text));
    }

    #[test]
    fn find_whitespace_normalized_match_returns_none_for_ambiguous() {
        let content = "item:\n  val: 1\nitem:\n  val: 1\n";
        let needle = "item:\n    val: 1";
        assert!(super::find_whitespace_normalized_match(content, needle).is_none());
    }

    #[test]
    fn find_whitespace_normalized_match_returns_none_for_non_matching() {
        let content = "fn hello() {}\n";
        let needle = "fn goodbye() {}";
        assert!(super::find_whitespace_normalized_match(content, needle).is_none());
    }

    #[test]
    fn find_similar_block_finds_unique_token_mismatch_neighbor() {
        let content = "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, C.memmove(buf), 0)\n    return buf.value\n";
        let needle = "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, ctypes.memmove(buf), 0)\n    return buf.value";
        let block =
            super::find_similar_block(content, needle).expect("unique token-mismatch block");
        assert_eq!(block.start_line, 1);
        assert_eq!(block.end_line, 4);
        assert_eq!(
            block.exact_text,
            "def get_wall():\n    buf = ctypes.create_unicode_buffer(256)\n    windll.user32.SystemParametersInfoW(0x0073, 0, C.memmove(buf), 0)\n    return buf.value"
        );
        assert!(!block.truncated);
    }

    #[test]
    fn find_similar_block_preserves_crlf_in_exact_text() {
        let content = "alpha = compute(x)\r\nbeta = other(y)\r\n";
        let needle = "alpha = compute(z)\nbeta = other(y)";
        let block = super::find_similar_block(content, needle).expect("crlf similar block");
        assert_eq!(block.exact_text, "alpha = compute(x)\r\nbeta = other(y)");
        assert!(content.contains(&block.exact_text));
    }

    #[test]
    fn find_similar_block_returns_none_when_ambiguous() {
        let content = "alpha = compute(x)\nguard one\nalpha = compute(x)\nguard two\n";
        let needle = "alpha = comput(x)";
        assert!(super::find_similar_block(content, needle).is_none());
    }

    #[test]
    fn find_similar_block_returns_none_for_unrelated_text() {
        let content = "fn hello() {}\nfn world() {}\n";
        let needle = "INSERT INTO users VALUES (1, 'x');";
        assert!(super::find_similar_block(content, needle).is_none());
    }

    #[test]
    fn find_similar_block_snippet_is_length_limited() {
        let line = format!("wallpaper_get({})", "x".repeat(4000));
        let content = format!("{line}\nnext line\n");
        let needle = format!("wallpaper_get({})", "x".repeat(4000));
        let block = super::find_similar_block(&content, &needle).expect("similar block found");
        assert!(block.truncated);
        assert!(block.exact_text.len() <= super::SIMILAR_SNIPPET_MAX_BYTES);
    }

    #[test]
    fn find_similar_block_skips_search_above_content_line_cap() {
        // One line past the content-line cap: the scan is skipped even
        // though a near-identical block exists, so a failed edit on a huge
        // file never blocks the handler (#3117 review G1.1).
        let content: String = (0..=super::SIMILAR_SEARCH_MAX_CONTENT_LINES)
            .map(|i| format!("alpha = compute_{i}(x)\n"))
            .collect();
        let needle = "alpha = compute_0(x)X";
        assert!(super::find_similar_block(&content, needle).is_none());
    }

    #[test]
    fn find_similar_block_skips_search_above_scored_line_cap() {
        // 10,091 windows of a 10-line needle = 100,910 scored line pairs,
        // just past the cap: skipped before allocating any bigram maps
        // (#3117 review G1.1).
        let content: String = (0..10_100)
            .map(|i| format!("alpha = compute_{i}(x)\n"))
            .collect();
        let needle = (0..10)
            .map(|i| format!("alpha = compute_{i}(x)X\n"))
            .collect::<String>();
        assert!(super::find_similar_block(&content, &needle).is_none());
    }

    #[test]
    fn find_similar_block_scores_precomputed_bigrams_unchanged_within_budget() {
        // A within-budget multi-line needle still finds the unique block
        // after the precompute refactor (#3117 review G1.1).
        let content: String = (0..300)
            .map(|i| format!("    value_{i} = compute_{i}(arg_{i})  # comment\n"))
            .collect();
        let needle = (150..160)
            .map(|i| format!("    value_{i} = compute_{i}(arg_{i})  # commentX\n"))
            .collect::<String>();
        let block = super::find_similar_block(&content, &needle.trim_end()).expect("similar block");
        assert_eq!(block.start_line, 151);
        assert_eq!(block.end_line, 160);
    }

    #[test]
    fn format_matched_lines_summary_single_line_match() {
        let content = "alpha\nbeta\ngamma\n";
        assert_eq!(
            super::format_matched_lines_summary(content, "beta", false),
            "on line 2 "
        );
    }

    #[test]
    fn format_matched_lines_summary_multi_line_needle() {
        let content = "line 1\nline 2\nline 3\nline 4\n";
        assert_eq!(
            super::format_matched_lines_summary(content, "line 2\nline 3", false),
            "on lines 2-3 "
        );
    }

    #[test]
    fn format_matched_lines_summary_multiple_matches() {
        let content = "foo\nbar\nfoo\nbaz\nfoo\n";
        assert_eq!(
            super::format_matched_lines_summary(content, "foo", true),
            "on lines 1, 3, 5 "
        );
    }

    #[test]
    fn format_matched_lines_summary_deduplicates_same_line_matches() {
        let content = "foo foo foo\n";
        assert_eq!(
            super::format_matched_lines_summary(content, "foo", true),
            "on line 1 "
        );
    }

    #[test]
    fn format_matched_lines_summary_more_than_five_distinct_lines() {
        let content = "a\nb\nc\nd\ne\nf\ng\n";
        assert_eq!(
            super::format_matched_lines_summary(content, "\n", true),
            "on lines 1, 2, 3, 4, 5 (and 2 more) "
        );
    }
}
