//! Match-based result pagination (#3687 part of the `search_core`
//! split): limit/offset paginate by match (not by file), and pages can
//! cross file boundaries.

// Test bodies moved verbatim from the former monolith (#3441);
// split into focused parts of `search_core` (#3687).

use super::super::harness::*;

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
