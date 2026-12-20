//! Directory/file skip behavior during search (#3687 part of the
//! `search_core` split): heavyweight directories, `.libragent` internal
//! artifacts (tmp/exports, tool-results), and the snake_case skip-count
//! keys reported in structured output.

// Test bodies moved verbatim from the former monolith (#3441);
// split into focused parts of `search_core` (#3687).

use super::super::harness::*;

#[tokio::test]
async fn file_name_search_uses_snake_case_skip_keys() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-file-name-skip-keys";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::create_dir_all(workspace_dir.join("node_modules/pkg")).expect("node_modules dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(
        workspace_dir.join("node_modules/pkg/index.ts"),
        "const hidden = true;\n",
    )
    .expect("write dependency file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "filePattern": "*.ts",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");

    assert_eq!(structured["skipped_directories"], json!(1));
    assert_eq!(structured["skipped_heavyweight_directories"], json!(1));
    assert_eq!(structured["skipped_gitignored_directories"], json!(0));
    assert!(
        structured.get("skippedDirectories").is_none(),
        "legacy camelCase key should be absent: {structured}"
    );
}

#[tokio::test]
async fn search_skips_heavy_directories_during_recursive_content_search() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-skip-heavy-dirs";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::create_dir_all(workspace_dir.join("node_modules/pkg")).expect("node_modules dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(
        workspace_dir.join("node_modules/pkg/index.js"),
        "const needle = true;\n",
    )
    .expect("write dependency file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/main.ts"),
        "expected workspace file in output: {text}"
    );
    assert!(
        !text.contains("node_modules/pkg/index.js"),
        "node_modules should be skipped: {text}"
    );
    assert!(
        text.contains("Skipped 1 heavyweight directory"),
        "skip summary should be visible: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["skipped_directories"], json!(1));
    assert_eq!(structured["skipped_heavyweight_directories"], json!(1));
    assert_eq!(structured["skipped_gitignored_directories"], json!(0));
}

#[tokio::test]
async fn search_skips_internal_tmp_and_exports_when_searching_workspace_root() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-skip-internal-artifacts";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::create_dir_all(workspace_dir.join(".libragent/tmp/process_123")).expect("tmp dir");
    std::fs::create_dir_all(workspace_dir.join(".libragent/exports/files")).expect("exports dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(
        workspace_dir.join(".libragent/tmp/process_123/stdout"),
        "const needle = true;\n",
    )
    .expect("write temp artifact");
    std::fs::write(
        workspace_dir.join(".libragent/exports/files/exported.ts"),
        "const needle = true;\n",
    )
    .expect("write export artifact");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/main.ts"),
        "expected workspace file in output: {text}"
    );
    assert!(
        !text.contains(".libragent/tmp/process_123/stdout"),
        "internal tmp artifacts should be skipped: {text}"
    );
    assert!(
        !text.contains(".libragent/exports/files/exported.ts"),
        "internal export artifacts should be skipped: {text}"
    );
}

#[tokio::test]
async fn search_skips_internal_tmp_and_exports_when_searching_inside_libragent() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-skip-internal-artifacts-from-libragent";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join(".libragent/tmp/process_123")).expect("tmp dir");
    std::fs::create_dir_all(workspace_dir.join(".libragent/exports/files")).expect("exports dir");
    std::fs::create_dir_all(workspace_dir.join(".libragent/tool-results"))
        .expect("tool results dir");
    std::fs::write(
        workspace_dir.join(".libragent/tmp/process_123/stdout"),
        "const needle = true;\n",
    )
    .expect("write temp artifact");
    std::fs::write(
        workspace_dir.join(".libragent/exports/files/exported.ts"),
        "const needle = true;\n",
    )
    .expect("write export artifact");
    std::fs::write(
        workspace_dir.join(".libragent/tool-results/visible.txt"),
        "const needle = true;\n",
    )
    .expect("write tool-results dump");
    std::fs::write(
        workspace_dir.join(".libragent/teamwork.json"),
        "const needle = true;\n",
    )
    .expect("write teamwork manifest");

    let result = server
        .handle_search(
            json!({
                "path": ".libragent",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("teamwork.json"),
        "non-internal .libragent files should remain searchable: {text}"
    );
    assert!(
        !text.contains("tool-results/visible.txt"),
        "tool-result dumps should be skipped even when searching .libragent: {text}"
    );
    assert!(
        !text.contains("tmp/process_123/stdout"),
        "internal tmp artifacts should be skipped even when searching .libragent: {text}"
    );
    assert!(
        !text.contains("exports/files/exported.ts"),
        "internal export artifacts should be skipped even when searching .libragent: {text}"
    );
}

#[tokio::test]
async fn search_skips_tool_result_dumps_when_searching_workspace_root() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-skip-tool-results-from-root";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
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
                "path": ".",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/main.ts"),
        "workspace source should remain searchable: {text}"
    );
    assert!(
        !text.contains("tool-results/call-1.txt"),
        "tool-result dumps must not appear in workspace search: {text}"
    );
}
