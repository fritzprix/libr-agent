//! `seeContent` tool handler.

use base64::{engine::general_purpose, Engine as _};
use serde_json::Value;

use super::fetch::{fetch_http_bytes, read_workspace_media_bytes};
use super::mime::resolve_image_mime;
use super::source::{parse_source, ContentSource};
use crate::mcp::builtin::error_guidance::{
    guided_error, missing_param_error, ErrorCategory, ToolGroup,
};
use crate::mcp::types::{MCPContent, MCPResult};

/// Handle the `seeContent` tool.
pub async fn handle_see_content(
    args: Value,
    workspace_dir: std::path::PathBuf,
    session_id: String,
) -> Result<MCPResult, String> {
    let url_str = match args.get("url").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => return Ok(missing_param_error("url", ToolGroup::Media)),
    };

    // The resolved local path is only a hint: storage externalization (#3500)
    // reuses `file://` URIs solely under `.libragent/tool-results/media/`, and
    // mutable workspace paths are snapshotted there content-addressed
    // (`<sha256>.<ext>`), so downloads use that hash name instead. HTTP loads
    // are persisted once under the media directory (UUID name), so download can
    // use `file://` instead of re-sending base64.
    let (bytes, content_type_header, local_file_uri) = {
        let source = match parse_source(&url_str) {
            Ok(s) => s,
            Err(e) => {
                return Ok(guided_error(
                    ErrorCategory::InvalidInput,
                    format!("Invalid source '{url_str}': {e}"),
                    ToolGroup::Media,
                )
                .to_mcp_result())
            }
        };
        match source {
            ContentSource::Http(url) => match fetch_http_bytes(&url).await {
                Ok((bytes, content_type)) => (bytes, content_type, None),
                Err(e) => {
                    return Ok(guided_error(
                        ErrorCategory::OperationFailed,
                        format!("Failed to fetch from '{url_str}': {e}"),
                        ToolGroup::Media,
                    )
                    .to_mcp_result())
                }
            },
            ContentSource::LocalFile(raw_path) => {
                match read_workspace_media_bytes(&raw_path, &workspace_dir, &session_id).await {
                    Ok((data, resolved_path)) => {
                        let uri = url::Url::from_file_path(&resolved_path)
                            .ok()
                            .map(|u| u.to_string());
                        (data, None, uri)
                    }
                    Err(result) => return Ok(result),
                }
            }
        }
    };

    let mime_type = match resolve_image_mime(&url_str, content_type_header.as_deref(), Some(&bytes))
    {
        Some(m) => m,
        None => {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "Could not determine image MIME type for '{url_str}'. \
                     Ensure the URL/path points to a supported image format \
                     (JPEG, PNG, GIF, WebP, BMP, SVG)."
                ),
                ToolGroup::Media,
            )
            .to_mcp_result());
        }
    };

    if !mime_type.starts_with("image/") {
        return Ok(guided_error(
            ErrorCategory::InvalidInput,
            format!("URL does not point to an image (detected MIME type: {mime_type})."),
            ToolGroup::Media,
        )
        .to_mcp_result());
    }

    let data = general_purpose::STANDARD.encode(&bytes);
    let size_kb = bytes.len() / 1024;

    let file_uri = local_file_uri.or_else(|| {
        super::persist_media_to_temp_file(
            &workspace_dir,
            &session_id,
            &bytes,
            super::extension_from_mime(&mime_type),
        )
        .map_err(|e| {
            log::warn!("Failed to persist loaded image to temp file: {e}");
            e
        })
        .ok()
    });

    Ok(MCPResult {
        content: Some(vec![
            MCPContent::Text {
                text: format!(
                    "✓ Image loaded ({size_kb} KB, {mime_type})\n\nSource: {url_str}\n\n\
                     Sample sparsely; for speech-in-video prefer media__listenContent \
                     on extracted audio."
                ),
            },
            MCPContent::Image {
                data: Some(data),
                uri: file_uri,
                mime_type,
            },
        ]),
        structured_content: None,
        is_error: Some(false),
    })
}
