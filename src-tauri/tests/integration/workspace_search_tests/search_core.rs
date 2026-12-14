// Filename/content search behavior tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;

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
async fn search_single_file_supports_multiline_regex_queries() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-single-file-multiline-regex";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("notes.txt"), "alpha\n  beta\ngamma\n")
        .expect("write test file");

    let result = server
        .handle_search(
            json!({
                "path": "notes.txt",
                "query": "alpha\\s+beta",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("Line 1: alpha"),
        "multiline regex should report the first covered line: {text}"
    );
    assert!(
        text.contains("Line 2:   beta"),
        "multiline regex should report the second covered line: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["total_matches"], json!(2));
}

#[tokio::test]
async fn search_directory_supports_multiline_regex_queries() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-directory-multiline-regex";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(
        workspace_dir.join("src/main.ts"),
        "const alpha = true;\nconst beta = true;\n",
    )
    .expect("write matching file");
    std::fs::write(workspace_dir.join("src/other.ts"), "const nope = true;\n")
        .expect("write non-matching file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "query": "alpha\\s*=\\s*true;\\s+const beta",
                "filePattern": "*.ts",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/main.ts"),
        "directory search should report the file containing the multiline match: {text}"
    );
    assert!(
        text.contains("- L1: `const alpha = true;`"),
        "directory search should include the first covered line: {text}"
    );
    assert!(
        text.contains("- L2: `const beta = true;`"),
        "directory search should include the second covered line: {text}"
    );
    assert!(
        !text.contains("src/other.ts"),
        "non-matching files should stay excluded: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["total_matches"], json!(2));
}

#[tokio::test]
async fn search_directory_paginates_content_results_by_match() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-directory-paginates-by-match";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(
        workspace_dir.join("src/alpha.ts"),
        "needle one\nneedle two\nneedle three\n",
    )
    .expect("write matching file");
    std::fs::write(workspace_dir.join("src/beta.ts"), "needle four\n").expect("write other file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "query": "needle",
                "filePattern": "*.ts",
                "limit": 2,
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("### `src/alpha.ts`"),
        "first page should include the first matching file: {text}"
    );
    assert!(
        text.contains("- L1: `needle one`") && text.contains("- L2: `needle two`"),
        "first page should include the first two matches, not all matches from the file: {text}"
    );
    assert!(
        !text.contains("needle three") && !text.contains("beta.ts"),
        "match pagination should stop after the requested number of matches: {text}"
    );
    assert!(
        text.contains("Showing 1 to 2 of 4 total matches"),
        "pagination summary should be match-based: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(2));
    assert_eq!(structured["total_matches"], json!(4));
    assert_eq!(structured["results"][0]["file"], json!("src/alpha.ts"));
    assert_eq!(
        structured["results"][0]["matches"].as_array().map(Vec::len),
        Some(2)
    );
}

#[tokio::test]
async fn search_directory_match_pagination_can_cross_file_boundaries() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-directory-cross-file-pagination";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(
        workspace_dir.join("src/alpha.ts"),
        "needle one\nneedle two\n",
    )
    .expect("write first file");
    std::fs::write(
        workspace_dir.join("src/beta.ts"),
        "needle three\nneedle four\n",
    )
    .expect("write second file");

    let result = server
        .handle_search(
            json!({
                "path": ".",
                "query": "needle",
                "filePattern": "*.ts",
                "limit": 2,
                "offset": 1,
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("### `src/alpha.ts`") && text.contains("### `src/beta.ts`"),
        "offset inside one file should still continue into the next file when needed: {text}"
    );
    assert!(
        text.contains("- L2: `needle two`") && text.contains("- L1: `needle three`"),
        "second page should contain the second and third matches overall: {text}"
    );
    assert!(
        !text.contains("- L1: `needle one`") && !text.contains("- L2: `needle four`"),
        "pagination should exclude matches outside the requested match window: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["results"].as_array().map(Vec::len), Some(2));
    assert_eq!(structured["results"][0]["file"], json!("src/alpha.ts"));
    assert_eq!(
        structured["results"][0]["matches"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(structured["results"][1]["file"], json!("src/beta.ts"));
    assert_eq!(
        structured["results"][1]["matches"].as_array().map(Vec::len),
        Some(1)
    );
}

#[tokio::test]
async fn search_multiline_mode_keeps_line_anchored_regex_working() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-multiline-mode-line-anchors";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("notes.txt"), "first\nsecond\nthird\n")
        .expect("write test file");

    let result = server
        .handle_search(
            json!({
                "path": "notes.txt",
                "query": "^second$",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("Line 2: second"),
        "^ and $ should still work as line anchors after multiline regex support: {text}"
    );
    assert!(
        !text.contains("Line 1: first") && !text.contains("Line 3: third"),
        "line-anchored regex should not overmatch: {text}"
    );
}

#[tokio::test]
async fn search_multiline_mode_keeps_line_anchored_regex_working_on_crlf_files() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-multiline-mode-line-anchors-crlf";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(
        workspace_dir.join("notes.txt"),
        "first\r\nsecond\r\nthird\r\n",
    )
    .expect("write test file");

    let result = server
        .handle_search(
            json!({
                "path": "notes.txt",
                "query": "^second$",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("search should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("Line 2: second"),
        "^ and $ should still work as line anchors on CRLF content: {text}"
    );
    assert!(
        !text.contains("Line 1: first") && !text.contains("Line 3: third"),
        "CRLF line-anchored regex should not overmatch: {text}"
    );
}

#[tokio::test]
async fn search_respects_gitignore_rules_during_recursive_content_search() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-gitignore";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::create_dir_all(workspace_dir.join("generated")).expect("generated dir");
    std::fs::write(workspace_dir.join(".gitignore"), "generated/\n").expect("write gitignore");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(
        workspace_dir.join("generated/ignored.ts"),
        "const needle = true;\n",
    )
    .expect("write ignored file");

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
        "expected tracked file in output: {text}"
    );
    assert!(
        !text.contains("generated/ignored.ts"),
        "gitignored file should be excluded: {text}"
    );
    assert!(
        text.contains("Skipped 1 .gitignore-matched directory"),
        "gitignore skip summary should be visible: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["skipped_directories"], json!(1));
    assert_eq!(structured["skipped_heavyweight_directories"], json!(0));
    assert_eq!(structured["skipped_gitignored_directories"], json!(1));
}

#[tokio::test]
async fn search_respects_nested_gitignore_rules_during_recursive_content_search() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-nested-gitignore";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("generated/ignored")).expect("ignored dir");
    std::fs::write(workspace_dir.join("generated/.gitignore"), "ignored/\n")
        .expect("write nested gitignore");
    std::fs::write(
        workspace_dir.join("generated/visible.ts"),
        "const needle = true;\n",
    )
    .expect("write visible file");
    std::fs::write(
        workspace_dir.join("generated/ignored/hidden.ts"),
        "const needle = true;\n",
    )
    .expect("write hidden file");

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
        text.contains("generated/visible.ts"),
        "expected visible file in output: {text}"
    );
    assert!(
        !text.contains("generated/ignored/hidden.ts"),
        "nested gitignored file should be excluded: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["skipped_gitignored_directories"], json!(1));
}

#[tokio::test]
async fn search_nested_star_gitignore_does_not_hide_sibling_files() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-nested-star-gitignore";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join(".venv")).expect("venv dir");
    std::fs::write(workspace_dir.join(".venv/.gitignore"), "*\n").expect("write nested gitignore");
    std::fs::write(workspace_dir.join(".venv/hidden.txt"), "needle\n").expect("write hidden file");
    std::fs::write(workspace_dir.join("README.md"), "needle in readme\n")
        .expect("write visible file");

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
        text.contains("README.md"),
        "sibling files outside the nested gitignore scope should remain searchable: {text}"
    );
    assert!(
        !text.contains(".venv/hidden.txt"),
        "nested '*' gitignore should only hide files in its own directory: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["files_searched"], json!(1));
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
