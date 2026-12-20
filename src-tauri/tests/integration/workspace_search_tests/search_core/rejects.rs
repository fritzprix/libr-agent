//! Search rejection paths (#3687 part of the `search_core` split):
//! direct searches targeting internal artifact files are rejected, and
//! invalid inputs (empty query, empty filePattern, oversized single
//! file) fail with explicit validation errors.

// Test bodies moved verbatim from the former monolith (#3441);
// split into focused parts of `search_core` (#3687).

use super::super::harness::*;

#[tokio::test]
async fn search_rejects_direct_internal_artifact_file_paths() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-reject-internal-artifact-file";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join(".libragent/tmp/process_123")).expect("tmp dir");
    std::fs::write(
        workspace_dir.join(".libragent/tmp/process_123/stdout"),
        "const needle = true;\n",
    )
    .expect("write temp artifact");

    let result = server
        .handle_search(
            json!({
                "path": ".libragent/tmp/process_123/stdout",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("Internal LibrAgent artifacts are excluded from search"),
        "direct internal artifact file searches should be rejected: {text}"
    );
}

#[tokio::test]
async fn search_rejects_direct_tool_result_dump_paths() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-reject-tool-result-dump";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join(".libragent/tool-results"))
        .expect("tool-results dir");
    std::fs::write(
        workspace_dir.join(".libragent/tool-results/call-1.txt"),
        "const needle = true;\n",
    )
    .expect("write tool-result dump");

    let result = server
        .handle_search(
            json!({
                "path": ".libragent/tool-results/call-1.txt",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("Internal LibrAgent artifacts are excluded from search"),
        "direct tool-result dump searches should be rejected: {text}"
    );
}

#[tokio::test]
async fn search_rejects_empty_query_strings() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-empty-query";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("notes.txt"), "alpha\nbeta\n").expect("write test file");

    let result = server
        .handle_search(
            json!({
                "path": "notes.txt",
                "query": "",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should return validation error");

    let text = extract_text_content(&result);
    assert_eq!(result.is_error, Some(true));
    assert!(
        text.contains("Invalid query: query must not be empty"),
        "empty query should be rejected explicitly: {text}"
    );
}

#[tokio::test]
async fn search_rejects_empty_file_patterns() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-empty-file-pattern";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("notes.txt"), "alpha\nbeta\n").expect("write test file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "filePattern": "",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should return validation error");

    let text = extract_text_content(&result);
    assert_eq!(result.is_error, Some(true));
    assert!(
        text.contains("Invalid filePattern: filePattern must not be empty"),
        "empty filePattern should be rejected explicitly: {text}"
    );
}

#[tokio::test]
async fn search_rejects_single_files_that_exceed_content_limit() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-large-file-limit";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    let large_file_path = workspace_dir.join("large.log");
    let oversized_content = vec![b'a'; 5 * 1024 * 1024 + 1];
    std::fs::write(&large_file_path, oversized_content).expect("write large file");

    let result = server
        .handle_search(
            json!({
                "path": "large.log",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should return MCPResult");

    let text = extract_text_content(&result);
    assert!(
        text.contains("exceeds the search limit"),
        "expected large file rejection message: {text}"
    );
    assert_eq!(result.is_error, Some(true));
}
