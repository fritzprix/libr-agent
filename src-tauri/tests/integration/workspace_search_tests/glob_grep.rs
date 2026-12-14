// glob_files / grep_files tool tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;
use crate::common;

#[tokio::test]
async fn search_skips_binary_looking_files_even_without_binary_extension() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-binary-skip";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(workspace_dir.join("blob"), b"\0needle\0").expect("write binary-ish file");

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
        "expected text file in output: {text}"
    );
    assert!(
        !text.contains("`blob`"),
        "binary-looking file should be skipped: {text}"
    );
    assert!(
        text.contains("Skipped 1 binary-looking file"),
        "binary skip summary should be visible: {text}"
    );

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["files_with_matches"], json!(1));
    assert_eq!(structured["skipped_binary_files"], json!(1));
}

#[tokio::test]
async fn glob_files_finds_by_pattern() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "glob-files-pattern";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "export {}\n").expect("write ts");
    std::fs::write(workspace_dir.join("README.md"), "# docs\n").expect("write md");

    let result = server
        .handle_glob_files(
            json!({
                "path": ".",
                "filePattern": "*.ts",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("globFiles should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("src/main.ts"), "expected ts match: {text}");
    assert!(
        !text.contains("README.md"),
        "md file should not match: {text}"
    );
}

#[tokio::test]
async fn glob_files_skips_tool_result_dumps() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "glob-files-skip-tool-results";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(workspace_dir.join("src/keep.txt"), "keep\n").expect("write source");
    std::fs::create_dir_all(workspace_dir.join(".libragent/tool-results"))
        .expect("tool-results dir");
    std::fs::write(
        workspace_dir.join(".libragent/tool-results/call-1.txt"),
        "dump\n",
    )
    .expect("write tool-result dump");

    let result = server
        .handle_glob_files(
            json!({
                "path": ".",
                "filePattern": "*.txt",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("globFiles should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/keep.txt"),
        "workspace txt should match: {text}"
    );
    assert!(
        !text.contains("tool-results/call-1.txt"),
        "tool-result dumps must not match glob: {text}"
    );
}

#[tokio::test]
async fn grep_files_finds_content() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-files-content";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::create_dir_all(workspace_dir.join("src")).expect("src dir");
    std::fs::write(workspace_dir.join("src/main.ts"), "const needle = true;\n")
        .expect("write source file");
    std::fs::write(workspace_dir.join("src/other.ts"), "const hay = true;\n")
        .expect("write other file");

    let result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should succeed");

    let text = extract_text_content(&result);
    assert!(
        text.contains("src/main.ts"),
        "expected match in main.ts: {text}"
    );
    assert!(
        !text.contains("other.ts"),
        "other.ts should not match: {text}"
    );
}

#[tokio::test]
async fn glob_files_rejects_empty_file_pattern() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "glob-files-empty-pattern";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let result = server
        .handle_glob_files(
            json!({
                "path": ".",
                "filePattern": "",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("globFiles should return");

    assert!(
        result.is_error.unwrap_or(false),
        "empty filePattern should error: {result:?}"
    );
    let text = extract_text_content(&result);
    assert!(text.contains("filePattern"), "{text}");
}

#[tokio::test]
async fn grep_files_rejects_empty_query() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-files-empty-query";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should return");

    assert!(
        result.is_error.unwrap_or(false),
        "empty query should error: {result:?}"
    );
    let text = extract_text_content(&result);
    assert!(text.contains("query"), "{text}");
}

#[tokio::test]
async fn grep_files_optional_file_pattern_scopes_results() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-files-pattern-scope";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("match.rs"), "needle\n").expect("write rs");
    std::fs::write(workspace_dir.join("match.ts"), "needle\n").expect("write ts");

    let result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "needle",
                "filePattern": "*.rs",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("match.rs"), "expected rs match: {text}");
    assert!(
        !text.contains("match.ts"),
        "ts file should be filtered out: {text}"
    );
}

#[tokio::test]
async fn grep_files_file_pattern_expands_brace_globs() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-files-brace-glob";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("match.rs"), "needle\n").expect("write rs");
    std::fs::write(workspace_dir.join("match.ts"), "needle\n").expect("write ts");
    std::fs::write(workspace_dir.join("match.py"), "needle\n").expect("write py");

    let result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "needle",
                "filePattern": "*.{rs,ts}",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("match.rs"), "expected rs match: {text}");
    assert!(text.contains("match.ts"), "expected ts match: {text}");
    assert!(
        !text.contains("match.py"),
        "py file should stay outside the brace glob: {text}"
    );
}

#[tokio::test]
async fn glob_files_file_pattern_expands_brace_globs() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "glob-files-brace-glob";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("a.yaml"), "x\n").expect("write yaml");
    std::fs::write(workspace_dir.join("b.yml"), "x\n").expect("write yml");
    std::fs::write(workspace_dir.join("c.json"), "x\n").expect("write json");

    let result = server
        .handle_glob_files(
            json!({
                "path": ".",
                "filePattern": "*.{yaml,yml}",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("globFiles should succeed");

    let text = extract_text_content(&result);
    assert!(text.contains("a.yaml"), "expected yaml: {text}");
    assert!(text.contains("b.yml"), "expected yml: {text}");
    assert!(!text.contains("c.json"), "json should be excluded: {text}");
}

#[tokio::test]
async fn search_files_compat_still_works() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "search-files-compat";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("legacy.ts"), "legacy-token\n").expect("write file");

    let glob_result = server
        .call_tool(
            "globFiles",
            json!({
                "path": ".",
                "filePattern": "*.ts",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("globFiles dispatch should succeed");
    let glob_text = extract_text_content(&glob_result);
    assert!(glob_text.contains("legacy.ts"), "{glob_text}");

    let grep_result = server
        .call_tool(
            "grepFiles",
            json!({
                "path": ".",
                "query": "legacy-token",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles dispatch should succeed");
    let grep_text = extract_text_content(&grep_result);
    assert!(grep_text.contains("legacy.ts"), "{grep_text}");

    let compat_result = server
        .call_tool(
            "searchFiles",
            json!({
                "path": ".",
                "query": "legacy-token",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("searchFiles compat dispatch should succeed");
    let compat_text = extract_text_content(&compat_result);
    assert!(compat_text.contains("legacy.ts"), "{compat_text}");
}

#[tokio::test]
async fn workspace_file_tools_expose_glob_and_grep_not_search_files() {
    use tauri_mcp_agent_lib::mcp::builtin::workspace::tools::file_tools;

    let names: Vec<String> = file_tools().into_iter().map(|tool| tool.name).collect();

    assert!(names.contains(&"globFiles".to_string()), "{names:?}");
    assert!(names.contains(&"grepFiles".to_string()), "{names:?}");
    assert!(!names.contains(&"searchFiles".to_string()), "{names:?}");
}

#[tokio::test]
async fn grep_files_binary_guidance_suggests_run_shell() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-binary-guidance";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    // 1. Single file binary sniff
    let bin_path = workspace_dir.join("sample.raw");
    std::fs::write(&bin_path, b"head\x00chunk\x00needle").expect("write binary");

    let result = server
        .handle_grep_files(
            json!({
                "path": "sample.raw",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should return");

    assert!(result.is_error.unwrap_or(false));
    let text = extract_text_content(&result);
    assert!(
        text.contains("workspace__runShell with `strings` or `grep -a`"),
        "{text}"
    );

    // 2. Directory skipped binary files
    let dir_result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "needle",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grepFiles should return");

    let dir_text = extract_text_content(&dir_result);
    assert!(
        dir_text.contains("Skipped 1 binary-looking file(s)"),
        "{dir_text}"
    );
    assert!(
        dir_text.contains("workspace__runShell (`strings`, `grep -a`)"),
        "{dir_text}"
    );
}

#[tokio::test]
async fn grep_files_hard_cuts_long_matching_lines() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "grep-long-matching-line";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    let long_line = format!("{}hf_secret_token{}", "x".repeat(8000), "y".repeat(8000));
    std::fs::write(workspace_dir.join("blob.json"), format!("{long_line}\n"))
        .expect("write long matching line");

    let file_result = server
        .handle_grep_files(
            json!({
                "path": "blob.json",
                "query": "hf_secret_token",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("file grep should succeed");
    let file_text = extract_text_content(&file_result);
    assert!(
        file_text.contains("hf_secret_token"),
        "preview must keep the match: {file_text}"
    );
    assert!(
        file_text.contains("chars total, line continues"),
        "long matching lines should hard-cut: {file_text}"
    );
    assert!(
        !file_text.contains(&"x".repeat(400)),
        "padding before the match must not be echoed: {file_text}"
    );
    assert!(
        file_text.len() < 2000,
        "file grep observation should stay small: {}",
        file_text.len()
    );

    let dir_result = server
        .handle_grep_files(
            json!({
                "path": ".",
                "query": "hf_secret_token",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("directory grep should succeed");
    let dir_text = extract_text_content(&dir_result);
    assert!(
        dir_text.contains("hf_secret_token"),
        "directory preview must keep the match: {dir_text}"
    );
    assert!(
        dir_text.contains("chars total, line continues"),
        "directory grep should hard-cut long lines: {dir_text}"
    );
    assert!(
        !dir_text.contains(&"x".repeat(400)),
        "directory grep must not echo the padding: {dir_text}"
    );
    assert!(
        dir_text.len() < 2000,
        "directory grep observation should stay small: {}",
        dir_text.len()
    );
}

#[tokio::test]
async fn glob_and_grep_report_missing_search_root() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "missing-root-test";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let glob = server
        .handle_glob_files(
            json!({ "path": ".appragent", "filePattern": "*.rs" }),
            Some(session_id.to_string()),
        )
        .await
        .expect("glob_files should return a result");
    let glob_text = extract_text_content(&glob);
    assert!(
        glob_text.contains("not found") && !glob_text.contains("No matches found"),
        "Expected missing-root error: {glob_text}"
    );

    let grep = server
        .handle_grep_files(
            json!({ "path": ".appragent", "query": "x" }),
            Some(session_id.to_string()),
        )
        .await
        .expect("grep_files should return a result");
    assert!(extract_text_content(&grep).contains("not found"));
}

// The session data directory and the unrelated directory both live under `target/`
// (`common::outside_os_temp_dir`): #2946 makes the OS temp directory an accepted file
// tool root, so a `tempdir()` fixture is no longer "outside"; the rejection this test
// checks would not be the one the guard computes.
#[tokio::test]
async fn search_rejection_for_data_dir_paths_names_skill_roots() {
    let temp_dir = common::outside_os_temp_dir("data-dir");
    let session_id = "data-dir-rejection-test";
    let server = build_workspace_server(&temp_dir, session_id);

    let data_dir_result = server
        .handle_glob_files(
            json!({ "path": temp_dir.to_string_lossy(), "filePattern": "*.db" }),
            Some(session_id.to_string()),
        )
        .await
        .expect("glob_files should return a result");
    let text = extract_text_content(&data_dir_result);
    assert!(
        text.contains("data directory") && text.contains("@system-skills/"),
        "Expected data-dir rejection naming skill roots: {text}"
    );

    let elsewhere = common::outside_os_temp_dir("elsewhere");
    let other_result = server
        .handle_glob_files(
            json!({ "path": elsewhere.to_string_lossy(), "filePattern": "*.db" }),
            Some(session_id.to_string()),
        )
        .await
        .expect("glob_files should return a result");
    assert!(!extract_text_content(&other_result).contains("data directory"));
}
