// Multiline, legacy alias, and guardrail tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;

#[tokio::test]
async fn edit_file_rejects_multiline_replace_without_end_hash() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-multiline-needs-end-hash";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\ngamma\n")
        .expect("write sample file");

    let anchors = format_as_hashlines("alpha\nbeta\ngamma\n");
    let first_anchor = anchors.lines().next().expect("first anchor");
    let first_anchor_prefix = first_anchor.split('|').next().expect("anchor prefix");
    let anchor_parts: Vec<&str> = first_anchor_prefix.split(':').collect();
    assert_eq!(anchor_parts.len(), 2);

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "endLine": 2,
                        "startAnchor": anchor_parts[1],
                        "content": "ALPHA\nBETA"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should return MCPResult");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text_content(&result);
    assert!(
        text.contains("requires 'end'") || text.contains("requires 'endAnchor'"),
        "expected missing end/endAnchor error, got: {text}"
    );
}

#[tokio::test]
async fn edit_file_allows_multiline_replace_with_end_anchor() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-multiline-with-end-hash";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\ngamma\n")
        .expect("write sample file");

    let anchors = format_as_hashlines("alpha\nbeta\ngamma\n");
    let anchor_lines: Vec<&str> = anchors.lines().collect();
    let start_parts: Vec<&str> = anchor_lines[0]
        .split('|')
        .next()
        .expect("start anchor prefix")
        .split(':')
        .collect();
    let end_parts: Vec<&str> = anchor_lines[1]
        .split('|')
        .next()
        .expect("end anchor prefix")
        .split(':')
        .collect();
    assert_eq!(start_parts.len(), 2);
    assert_eq!(end_parts.len(), 2);

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "endLine": 2,
                        "startAnchor": start_parts[1],
                        "endAnchor": end_parts[1],
                        "content": "ALPHA\nBETA"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "ALPHA\nBETA\ngamma\n");
}

#[tokio::test]
async fn legacy_replace_lines_alias_still_routes_through_edit_file() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "legacy-replace-lines-alias";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let anchors = format_as_hashlines("alpha\nbeta\n");
    let start_anchor = anchors
        .lines()
        .next()
        .and_then(|line| line.split('|').next())
        .and_then(|prefix| prefix.split(':').nth(1))
        .expect("start anchor");

    let result = server
        .handle_replace_lines(
            json!({
                "path": "sample.txt",
                "line": 1,
                "anchor": start_anchor,
                "new_value": "ALPHA"
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("legacy alias should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "ALPHA\nbeta\n");
}

#[tokio::test]
async fn legacy_edit_file_insert_after_flag_still_works() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "legacy-edit-file-insert-after-flag";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "line": 0,
                        "insertAfter": true,
                        "new_value": "header"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("legacy insertAfter edit should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "header\nalpha\nbeta\n");
}

#[tokio::test]
async fn legacy_edit_file_empty_new_value_still_deletes() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "legacy-edit-file-empty-new-value-delete";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let anchors = format_as_hashlines("alpha\nbeta\n");
    let start_anchor = anchors
        .lines()
        .next()
        .and_then(|line| line.split('|').next())
        .and_then(|prefix| prefix.split(':').nth(1))
        .expect("start anchor");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "line": 1,
                        "anchor": start_anchor,
                        "new_value": ""
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("legacy empty new_value delete should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "beta\n");
}

#[tokio::test]
async fn edit_file_rejects_stale_anchor_without_partial_write() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-stale-anchor";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("b.txt"), "one\ntwo\n").expect("write b");

    let result = server
        .handle_edit_file(
            json!({
                "path": "b.txt",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "startAnchor": "deadbe",
                        "content": "ONE"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("editFile should return MCPResult");

    assert_eq!(result.is_error, Some(true));
    let text = extract_text_content(&result);
    assert!(
        text.contains("STALE ANCHOR"),
        "expected stale anchor error, got: {text}"
    );
    assert!(
        text.contains("edit #1"),
        "stale anchor error should identify the edit index, got: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(workspace_dir.join("b.txt")).expect("read b"),
        "one\ntwo\n"
    );
}

use crate::integration::env_var_guard::EnvVarGuard;

#[tokio::test]
async fn edit_file_rejects_oversized_target_file() {
    let _env_guard = EnvVarGuard::set_temp("LIBRAGENT_MAX_FILE_SIZE", "10");
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-size-limit";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("large.txt"), "01234567890123456789").expect("write file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "large.txt",
                "edits": [{ "content": "x" }]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("editFile should return");

    assert!(
        result.is_error.unwrap_or(false),
        "oversized file should fail, got: {:?}",
        result
    );
    let text = extract_text_content(&result);
    assert!(
        text.contains("exceeds the maximum allowed size") || text.contains("File size error"),
        "expected size-limit error, got: {text}"
    );
}

#[tokio::test]
async fn edit_file_rejects_more_than_max_edits() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-max-edits";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "line\n").expect("write sample file");

    let edits: Vec<serde_json::Value> = (0..51).map(|_| json!({ "content": "x" })).collect();

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": edits
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("editFile should return");

    assert!(
        result.is_error.unwrap_or(false),
        "more than 50 edits should fail, got: {:?}",
        result
    );
    let text = extract_text_content(&result);
    assert!(
        text.contains("exceeds the maximum of 50") || text.contains("more than 50 items"),
        "expected max-edits error, got: {text}"
    );
}

#[tokio::test]
async fn edit_file_content_only_prepends_without_start_line() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-content-prepend";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "body\n").expect("write sample file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [{ "content": "header\n" }]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("editFile should return");

    assert!(
        !result.is_error.unwrap_or(true),
        "content-only prepend should succeed, got: {:?}",
        result
    );
    assert_eq!(
        std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read sample"),
        "header\nbody\n"
    );
}
