// Single-file edit_file tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;

#[tokio::test]
async fn edit_file_flat_start_ref_replaces_single_line() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-flat-start-ref";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");
    let start = line_ref(&format_as_hashlines("alpha\nbeta\n"), 1);

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "start": start,
                "content": "ALPHA"
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("flat edit should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "ALPHA\nbeta\n");
}

#[tokio::test]
async fn edit_file_flat_start_and_end_replace_range() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-flat-start-end";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "a\nb\nc\nd\n").expect("write sample file");
    let hashlines = format_as_hashlines("a\nb\nc\nd\n");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "start": line_ref(&hashlines, 2),
                "end": line_ref(&hashlines, 3),
                "content": "BC"
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("flat range edit should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "a\nBC\nd\n");
}

#[tokio::test]
async fn edit_file_rejects_hashless_replace_of_existing_line() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-requires-hashes";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "content": "ALPHA"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should return MCPResult");

    let text = extract_text_content(&result);
    assert_eq!(result.is_error, Some(true));
    assert!(
        text.contains("requires 'anchor'"),
        "expected missing-anchor error, got: {text}"
    );
}

#[tokio::test]
async fn edit_file_allows_hashless_insert_at_top() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-allows-top-insert";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "op": "insert_after",
                        "startLine": 0,
                        "content": "header"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should succeed");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "header\nalpha\nbeta\n");
}

#[tokio::test]
async fn edit_file_missing_target_reports_file_not_found_before_anchor_guidance() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-missing-target";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let result = server
        .handle_edit_file(
            json!({
                "path": "missing.txt",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "content": "hello"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should return MCPResult");

    let text = extract_text_content(&result);
    assert_eq!(result.is_error, Some(true));
    assert!(
        text.contains("does not exist"),
        "expected missing-file guidance, got: {text}"
    );
    assert!(
        !text.contains("requires 'anchor'"),
        "path errors should be reported before anchor guidance: {text}"
    );
}

#[tokio::test]
async fn edit_file_directory_target_reports_directory_error_before_anchor_guidance() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-directory-target";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("sample-dir")).expect("create sample dir");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample-dir",
                "edits": [
                    {
                        "op": "replace",
                        "startLine": 1,
                        "content": "hello"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should return MCPResult");

    let text = extract_text_content(&result);
    assert_eq!(result.is_error, Some(true));
    assert!(
        text.contains("is a directory, not a file"),
        "expected directory-specific guidance, got: {text}"
    );
    assert!(
        text.contains("Use workspace__listDirectory"),
        "directory guidance should point at listDirectory: {text}"
    );
}

#[tokio::test]
async fn edit_file_ignores_anchors_for_top_insert() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-top-insert-anchor";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    let result = server
        .handle_edit_file(
            json!({
                "path": "sample.txt",
                "edits": [
                    {
                        "op": "insert_after",
                        "startLine": 0,
                        "startAnchor": "abcdef",
                        "content": "header"
                    }
                ]
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("edit should return MCPResult");

    assert_eq!(result.is_error, Some(false));
    let updated = std::fs::read_to_string(workspace_dir.join("sample.txt")).expect("read updated");
    assert_eq!(updated, "header\nalpha\nbeta\n");
}

#[tokio::test]
async fn edit_file_rejects_start_line_zero_for_replace_and_delete() {
    let _env_test_read_scope = crate::integration::env_var_guard::EnvTestReadGuard::acquire();
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "edit-file-rejects-zero-start-line";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("sample.txt"), "alpha\nbeta\n").expect("write sample file");

    for op in ["replace", "delete"] {
        let mut edit = json!({
            "op": op,
            "startLine": 0,
        });
        if op == "replace" {
            edit["content"] = json!("HEADER");
        }

        let result = server
            .handle_edit_file(
                json!({
                "path": "sample.txt",
                "edits": [edit]
                }),
                Some(session_id.to_string()),
            )
            .await
            .expect("edit should return MCPResult");

        let text = extract_text_content(&result);
        assert_eq!(result.is_error, Some(true));
        assert!(
            text.contains("'start' must be a 1-based")
                || text.contains("'startLine' must be >= 1")
                || text.contains("do not match the declared schema"),
            "expected invalid startLine guidance for op={op}, got: {text}"
        );
    }
}
