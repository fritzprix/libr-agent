// write_file create/overwrite/append tests.
//
// Test bodies moved verbatim from the former monolith (#3441).
use super::harness::*;

#[test]
fn write_file_schema_property_order_is_path_mode_content() {
    use tauri_mcp_agent_lib::mcp::builtin::workspace::tools::file_tools::create_write_file_tool;
    use tauri_mcp_agent_lib::mcp::schema::JSONSchemaType;

    let tool = create_write_file_tool();
    let JSONSchemaType::Object {
        properties: Some(properties),
        ..
    } = &tool.input_schema.schema_type
    else {
        panic!("writeFile schema should be an object");
    };

    let keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["path", "mode", "content"],
        "writeFile properties must serialize as path → mode → content"
    );

    let serialized = serde_json::to_value(&tool.input_schema).expect("serialize schema");
    let prop_keys: Vec<&str> = serialized["properties"]
        .as_object()
        .expect("properties object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(prop_keys, vec!["path", "mode", "content"]);
}

#[tokio::test]
async fn write_file_create_redirects_to_suffixed_path_when_target_exists() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-create-suffix";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("art.html"), "<html>existing</html>\n")
        .expect("seed existing file");

    let result = server
        .handle_write_file(
            json!({
                "path": "art.html",
                "content": "<html>new</html>\n",
                "mode": "create",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("write should succeed with alternate path");

    let text = extract_text_content(&result);
    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");

    assert_ne!(
        result.is_error,
        Some(true),
        "auto-suffix create should succeed, not error: {text}"
    );
    assert_eq!(structured["path"], json!("art-1.html"));
    assert_eq!(structured["requested_path"], json!("art.html"));
    assert_eq!(structured["path_adjusted"], json!(true));
    assert_eq!(structured["suffix"], json!(1));

    assert!(
        text.contains("Alternate Path") || text.contains("already existed"),
        "response must clearly state the path was redirected: {text}"
    );
    assert!(
        text.contains("art.html") && text.contains("art-1.html"),
        "response must show both requested and actual paths: {text}"
    );
    assert!(
        text.contains("still use the previous file") && text.contains("Use `art-1.html`"),
        "response must state that the requested path still holds the old file: {text}"
    );
    assert!(
        text.contains("mode\": \"overwrite\"") || text.contains("\"mode\": \"overwrite\""),
        "response must teach overwrite for intentional replace: {text}"
    );
    assert!(
        text.contains(tauri_mcp_agent_lib::mcp::builtin::workspace::edit_mode::PRIMARY_EDIT_TOOL),
        "response must mention {} for in-place edits: {text}",
        tauri_mcp_agent_lib::mcp::builtin::workspace::edit_mode::PRIMARY_EDIT_TOOL
    );
    assert!(
        text.contains("IMPORTANT:") || text.contains("Continue with"),
        "next steps must tell the agent to use the alternate path: {text}"
    );

    let original = std::fs::read_to_string(workspace_dir.join("art.html")).expect("read original");
    assert_eq!(
        original, "<html>existing</html>\n",
        "original file must remain unchanged"
    );
    let written =
        std::fs::read_to_string(workspace_dir.join("art-1.html")).expect("read alternate");
    assert_eq!(written, "<html>new</html>\n");
}

#[tokio::test]
async fn write_file_create_increments_suffix_when_prior_alternates_exist() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-create-suffix-increment";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    std::fs::write(workspace_dir.join("report.md"), "v0\n").expect("seed report.md");
    std::fs::write(workspace_dir.join("report-1.md"), "v1\n").expect("seed report-1.md");

    let result = server
        .handle_write_file(
            json!({
                "path": "report.md",
                "content": "v2\n",
                "mode": "create",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("write should succeed");

    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");
    assert_eq!(structured["path"], json!("report-2.md"));
    assert_eq!(structured["suffix"], json!(2));
    assert_eq!(
        std::fs::read_to_string(workspace_dir.join("report-2.md")).expect("read"),
        "v2\n"
    );
}

#[tokio::test]
async fn write_file_overwrite_returns_structured_changes_and_skips_content_echo_by_default() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-overwrite-changes";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    let original = "line1\nline2\nline3\n";
    std::fs::write(workspace_dir.join("config.txt"), original).expect("seed file");

    let result = server
        .handle_write_file(
            json!({
                "path": "config.txt",
                "content": "line1\nline2_changed\nline3\nline4\n",
                "mode": "overwrite",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("overwrite should succeed");

    let text = extract_text_content(&result);
    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");

    assert_eq!(structured["action"], json!("overwritten"));
    assert_eq!(structured["mode"], json!("overwrite"));
    assert_eq!(structured["changes"]["previous_lines"], json!(3));
    assert_eq!(
        structured["changes"]["previous_bytes"],
        json!(original.len())
    );
    assert_eq!(structured["changes"]["new_lines"], json!(4));
    assert_eq!(
        structured["changes"]["new_bytes"],
        json!("line1\nline2_changed\nline3\nline4\n".len())
    );
    assert_eq!(structured["changes"]["lines_added"], json!(2));
    assert_eq!(structured["changes"]["lines_removed"], json!(1));

    assert!(
        text.contains("**Changes:**"),
        "overwrite text channel should include a diff summary: {text}"
    );
    assert!(
        text.contains("- line2") && text.contains("+ line2_changed"),
        "overwrite text channel should include a truncated diff body: {text}"
    );

    #[cfg(feature = "workspace-str-replace")]
    {
        assert!(
            !text.contains("line2_changed\nline3\nline4"),
            "default strReplace build should not echo the full new content after overwrite: {text}"
        );
        assert!(
            !text.contains("Current content preview"),
            "strReplace overwrite should not attach a content-preview block: {text}"
        );
    }

    #[cfg(all(
        feature = "workspace-edit-file",
        not(feature = "workspace-str-replace")
    ))]
    assert!(
        text.contains("1:") && text.contains("4:"),
        "editFile builds should still return post-write anchors after overwrite: {text}"
    );
}

#[tokio::test]
async fn write_file_create_skips_content_echo_without_line_anchors() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-create-lean-preview";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let unique_body = "unique-create-body-xyz-991\nsecond-line\n";
    let result = server
        .handle_write_file(
            json!({
                "path": "notes.md",
                "content": unique_body,
                "mode": "create",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("create should succeed");

    let text = extract_text_content(&result);
    let structured = result
        .structured_content
        .as_ref()
        .expect("structured content expected");

    assert_eq!(structured["action"], json!("created"));
    assert_eq!(structured["lines"], json!(2));
    assert!(
        text.contains("**✅ New File Created Successfully**"),
        "create should keep the success header: {text}"
    );

    #[cfg(feature = "workspace-str-replace")]
    assert!(
        !text.contains("unique-create-body-xyz-991"),
        "strReplace create should not echo the written content: {text}"
    );

    #[cfg(all(
        feature = "workspace-edit-file",
        not(feature = "workspace-str-replace")
    ))]
    assert!(
        text.contains("unique-create-body-xyz-991"),
        "editFile create should include anchored preview for follow-up edits: {text}"
    );
}

#[tokio::test]
async fn write_file_create_success_omits_routine_edit_tool_promotion() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-create-no-edit-promotion";
    let server = build_workspace_server(temp_dir.path(), session_id);

    let result = server
        .handle_write_file(
            json!({
                "path": "main.py",
                "content": "print('hello')\n",
                "mode": "create",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("create should succeed");

    let text = extract_text_content(&result);
    assert!(
        !text.contains("💡 Next:"),
        "routine create success should not use legacy Next hint format: {text}"
    );
    assert!(
        !text.contains("targeted edits"),
        "routine create success should not promote the primary edit tool: {text}"
    );
    assert!(
        !text.contains("Suggested Follow-ups"),
        "routine create without collision/truncation should omit follow-up bullets: {text}"
    );
}

#[tokio::test]
async fn write_file_overwrite_soft_guard_hint_for_large_files() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-overwrite-soft-guard";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    let original = (1..=45)
        .map(|index| format!("line-{index}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace_dir.join("big.txt"), format!("{original}\n")).expect("seed file");

    let result = server
        .handle_write_file(
            json!({
                "path": "big.txt",
                "content": format!("{original}\nextra\n"),
                "mode": "overwrite",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("overwrite should succeed");

    let text = extract_text_content(&result);
    assert_ne!(
        result.is_error,
        Some(true),
        "soft-guard must not fail the write: {text}"
    );
    assert!(
        text.contains("partial line edits are handled by")
            && text.contains(
                tauri_mcp_agent_lib::mcp::builtin::workspace::edit_mode::PRIMARY_EDIT_TOOL
            ),
        "large overwrite should note overwrite vs partial-edit boundary: {text}"
    );
}

#[test]
fn write_file_schema_describes_overwrite_as_full_file_replacement_only() {
    use tauri_mcp_agent_lib::mcp::builtin::workspace::tools::file_tools::create_write_file_tool;

    let tool = create_write_file_tool();
    assert!(
        tool.description.contains("full-file replacement")
            || tool.description.contains("entire file"),
        "writeFile description should steer overwrite toward full-file replacement: {}",
        tool.description
    );

    let serialized = serde_json::to_value(&tool.input_schema).expect("serialize schema");
    let mode_desc = serialized["properties"]["mode"]["description"]
        .as_str()
        .expect("mode description");
    assert!(
        mode_desc.contains("entire-file replacement") || mode_desc.contains("few-line"),
        "mode description should discourage overwrite for small edits: {mode_desc}"
    );
}

#[tokio::test]
async fn write_file_append_returns_updated_anchors_without_forcing_followup_read() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-append-anchors";
    let server = build_workspace_server(temp_dir.path(), session_id);

    server
        .handle_write_file(
            json!({
                "path": "notes.txt",
                "content": "alpha\n",
                "mode": "create",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("initial write should succeed");

    let append_result = server
        .handle_write_file(
            json!({
                "path": "notes.txt",
                "content": "beta\n",
                "mode": "append",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("append write should succeed");

    let text = extract_text_content(&append_result);
    assert!(
        text.contains("**✅ Content Appended Successfully**"),
        "append response should keep the append-specific success header: {text}"
    );
    assert!(
        text.contains("Append is verbatim"),
        "append response should explain newline behavior: {text}"
    );
    #[cfg(feature = "workspace-edit-file")]
    assert!(
        text.contains("1:") && text.contains("2:"),
        "append response should include current anchored lines for immediate follow-up edits: {text}"
    );
    #[cfg(feature = "workspace-str-replace")]
    {
        assert!(
            text.contains("alpha") && text.contains("beta"),
            "append response should include raw file preview for strReplace builds: {text}"
        );
        assert!(
            !text.contains("Current anchors"),
            "strReplace builds should not label preview as anchors: {text}"
        );
    }
    assert!(
        !text.contains("Use `readFile` to see the full content including the appended part."),
        "append response should not force a follow-up read just to inspect the result: {text}"
    );
}

#[tokio::test]
async fn write_file_append_truncation_keeps_appended_tail_visible() {
    let temp_dir = tempdir().expect("temp dir");
    let session_id = "write-file-append-tail-preview";
    let server = build_workspace_server(temp_dir.path(), session_id);
    let workspace_dir = server.get_workspace_dir(session_id);

    let original = (1..=140)
        .map(|index| format!("line-{index}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace_dir.join("notes.txt"), format!("{original}\n"))
        .expect("seed large file");

    let append_result = server
        .handle_write_file(
            json!({
                "path": "notes.txt",
                "content": "fresh-tail-line\n",
                "mode": "append",
            }),
            Some(session_id.to_string()),
        )
        .await
        .expect("append write should succeed");

    let text = extract_text_content(&append_result);
    assert!(
        text.contains("showing last"),
        "truncated append response should explain that it is showing the tail: {text}"
    );
    assert!(
        text.contains("fresh-tail-line"),
        "truncated append response should include the appended line in the preview: {text}"
    );
    #[cfg(feature = "workspace-edit-file")]
    assert!(
        text.contains("\n42:") && !text.contains("\n1:"),
        "truncated append response should keep the tail window instead of restarting from line 1: {text}"
    );
    #[cfg(feature = "workspace-str-replace")]
    assert!(
        text.contains("line-42") && text.contains("```\nline-42"),
        "truncated append preview should start at the tail window, not line 1: {text}"
    );
}
