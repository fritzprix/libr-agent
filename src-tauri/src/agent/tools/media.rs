use crate::mcp::types::MCPContent;
use crate::services::WorkspaceService;
use base64::engine::general_purpose;
use base64::Engine;
use sha2::{Digest, Sha256};
use std::path::Path;
use url::Url;

const TOOL_RESULT_MEDIA_DIR: &str = ".libragent/tool-results/media";

fn media_extension_for_mime(mime_type: &str) -> &'static str {
    match mime_type {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/svg+xml" => "svg",
        "audio/mpeg" => "mp3",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/ogg" => "ogg",
        "audio/aac" => "aac",
        "audio/flac" => "flac",
        "audio/webm" => "webm",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/ogg" => "ogv",
        "video/quicktime" => "mov",
        "video/x-matroska" => "mkv",
        "video/x-msvideo" => "avi",
        _ => "bin",
    }
}

fn media_relative_path_from_bytes(bytes: &[u8], mime_type: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = format!("{:x}", hasher.finalize());
    format!(
        "{}/{}.{}",
        TOOL_RESULT_MEDIA_DIR,
        digest,
        media_extension_for_mime(mime_type)
    )
}

async fn persist_tool_result_media(
    session_id: &str,
    bytes: &[u8],
    mime_type: &str,
) -> Result<String, String> {
    let relative_path = media_relative_path_from_bytes(bytes, mime_type);
    WorkspaceService::workspace_write_file(&relative_path, bytes, Some(session_id.to_string()))
        .await
        .map_err(|error| {
            format!(
                "Failed to persist tool-result media '{}' for session {}: {}",
                relative_path, session_id, error
            )
        })?;

    let session_manager = crate::session::get_session_manager()?;
    let absolute_path = session_manager
        .get_session_workspace_dir_by_id(session_id)
        .join(&relative_path);

    Url::from_file_path(&absolute_path)
        .map(|url| url.to_string())
        .map_err(|_| {
            format!(
                "Failed to convert persisted media path '{}' into file URL",
                absolute_path.display()
            )
        })
}

/// Reuse a tool-provided `file://` URI only when it resolves inside the
/// tool-result media directory (`.libragent/tool-results/media/`).
///
/// Builtin tools may already persist bytes (e.g. screenshots) and attach a
/// workspace-scoped URI so download can avoid re-shipping base64. Only that
/// directory is safe to reuse: its files are written once (content-addressed
/// or UUID names) and never overwritten, so re-hydration stays byte-stable
/// and the provider prompt-cache prefix survives. Any other workspace path
/// (e.g. `outputs/render.png`, `.libragent/tmp/...`) is mutable — it can be
/// overwritten or deleted later — so it must not be reused; the caller
/// snapshots the inline bytes under the media directory instead (#3500).
pub(crate) fn reuse_workspace_file_uri_if_valid(uri: &str, workspace_dir: &Path) -> Option<String> {
    let parsed = Url::parse(uri).ok()?;
    if parsed.scheme() != "file" {
        return None;
    }
    let path = parsed.to_file_path().ok()?;
    let canonical_workspace = std::fs::canonicalize(workspace_dir).ok()?;
    let canonical_media_dir =
        std::fs::canonicalize(canonical_workspace.join(TOOL_RESULT_MEDIA_DIR)).ok()?;
    let canonical_file = std::fs::canonicalize(&path).ok()?;
    if !canonical_file.starts_with(&canonical_media_dir) {
        return None;
    }
    Url::from_file_path(&canonical_file)
        .ok()
        .map(|url| url.to_string())
}

async fn externalize_inline_media(
    session_id: &str,
    data: String,
    uri: Option<String>,
    mime_type: String,
    kind: MediaKind,
) -> Result<MCPContent, String> {
    if let Some(existing_uri) = uri.as_deref() {
        if let Ok(session_manager) = crate::session::get_session_manager() {
            let workspace_dir = session_manager.get_session_workspace_dir_by_id(session_id);
            if let Some(reused) = reuse_workspace_file_uri_if_valid(existing_uri, &workspace_dir) {
                return Ok(kind.with_uri(reused, mime_type));
            }
        }
    }

    let bytes = general_purpose::STANDARD.decode(&data).map_err(|error| {
        format!(
            "Failed to decode {} payload for session {}: {}",
            kind.label(),
            session_id,
            error
        )
    })?;
    let file_url = persist_tool_result_media(session_id, &bytes, &mime_type).await?;
    Ok(kind.with_uri(file_url, mime_type))
}

enum MediaKind {
    Image,
    Audio,
    Video,
}

impl MediaKind {
    fn label(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Audio => "audio",
            Self::Video => "video",
        }
    }

    fn with_uri(&self, uri: String, mime_type: String) -> MCPContent {
        match self {
            Self::Image => MCPContent::Image {
                data: None,
                uri: Some(uri),
                mime_type,
            },
            Self::Audio => MCPContent::Audio {
                data: None,
                uri: Some(uri),
                mime_type,
            },
            Self::Video => MCPContent::Video {
                data: None,
                uri: Some(uri),
                mime_type,
            },
        }
    }
}

pub async fn externalize_media_content_for_storage(
    session_id: &str,
    content: Vec<MCPContent>,
) -> Result<Vec<MCPContent>, String> {
    let mut next_content = Vec::with_capacity(content.len());

    for item in content {
        match item {
            MCPContent::Image {
                data: Some(data),
                uri,
                mime_type,
            } => {
                next_content.push(
                    externalize_inline_media(session_id, data, uri, mime_type, MediaKind::Image)
                        .await?,
                );
            }
            MCPContent::Audio {
                data: Some(data),
                uri,
                mime_type,
            } => {
                next_content.push(
                    externalize_inline_media(session_id, data, uri, mime_type, MediaKind::Audio)
                        .await?,
                );
            }
            MCPContent::Video {
                data: Some(data),
                uri,
                mime_type,
            } => {
                next_content.push(
                    externalize_inline_media(session_id, data, uri, mime_type, MediaKind::Video)
                        .await?,
                );
            }
            other => next_content.push(other),
        }
    }

    Ok(next_content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    #[test]
    fn reuse_workspace_file_uri_accepts_in_workspace_file() {
        let temp = tempfile::tempdir().unwrap();
        let media_dir = temp.path().join(TOOL_RESULT_MEDIA_DIR);
        fs::create_dir_all(&media_dir).unwrap();
        let file_path = media_dir.join("shot.png");
        let mut file = fs::File::create(&file_path).unwrap();
        file.write_all(b"png-bytes").unwrap();

        let uri = Url::from_file_path(&file_path).unwrap().to_string();
        let reused = reuse_workspace_file_uri_if_valid(&uri, temp.path()).expect("should reuse");
        let reused_path = Url::parse(&reused).unwrap().to_file_path().unwrap();
        assert_eq!(
            fs::canonicalize(&reused_path).unwrap(),
            fs::canonicalize(&file_path).unwrap()
        );
    }

    #[test]
    fn reuse_workspace_file_uri_rejects_outside_workspace() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file_path = outside.path().join("escape.png");
        fs::write(&file_path, b"png-bytes").unwrap();

        let uri = Url::from_file_path(&file_path).unwrap().to_string();
        assert!(reuse_workspace_file_uri_if_valid(&uri, workspace.path()).is_none());
    }

    #[test]
    fn reuse_workspace_file_uri_rejects_non_file_schemes() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            reuse_workspace_file_uri_if_valid("https://example.com/a.png", temp.path()).is_none()
        );
    }

    #[test]
    fn reuse_workspace_file_uri_rejects_missing_file() {
        let temp = tempfile::tempdir().unwrap();
        let missing = temp.path().join("missing.png");
        let uri = Url::from_file_path(&missing).unwrap().to_string();
        assert!(reuse_workspace_file_uri_if_valid(&uri, temp.path()).is_none());
    }

    #[test]
    fn reuse_workspace_file_uri_rejects_mutable_files_outside_media_dir() {
        // #3500: a user workspace file (e.g. outputs/render.png) can be
        // overwritten or deleted by a later turn, so reusing its URI would
        // silently change the historical prompt bytes and break the provider
        // prompt cache. Only the immutable tool-result media dir is reusable.
        let temp = tempfile::tempdir().unwrap();
        let media_dir = temp.path().join(TOOL_RESULT_MEDIA_DIR);
        fs::create_dir_all(&media_dir).unwrap();
        let outputs_dir = temp.path().join("outputs");
        fs::create_dir_all(&outputs_dir).unwrap();
        let mutable_path = outputs_dir.join("render.png");
        fs::write(&mutable_path, b"png-bytes-v1").unwrap();

        let mutable_uri = Url::from_file_path(&mutable_path).unwrap().to_string();
        assert!(reuse_workspace_file_uri_if_valid(&mutable_uri, temp.path()).is_none());

        // The same bytes stored under the media directory are immutable and
        // stay reusable.
        let immutable_path = media_dir.join("abc123.png");
        fs::write(&immutable_path, b"png-bytes-v1").unwrap();
        let immutable_uri = Url::from_file_path(&immutable_path).unwrap().to_string();
        assert!(reuse_workspace_file_uri_if_valid(&immutable_uri, temp.path()).is_some());
    }

    #[tokio::test]
    async fn externalize_snapshots_mutable_workspace_file_instead_of_reusing_uri() {
        // #3500: a tool result that carries both inline data and a mutable
        // workspace URI must be snapshotted content-addressed under
        // `.libragent/tool-results/media/` instead of reusing the mutable path.
        let session_id = format!("test-media-snapshot-{}", uuid::Uuid::new_v4());
        let raw_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let manager = crate::session::get_session_manager().expect("session manager");
        let workspace_dir = manager.get_session_workspace_dir_by_id(&session_id);
        let mutable_rel = workspace_dir.join("outputs").join("render.png");
        fs::create_dir_all(mutable_rel.parent().unwrap()).unwrap();
        fs::write(&mutable_rel, b"placeholder").unwrap();
        let mutable_uri = Url::from_file_path(&mutable_rel).unwrap().to_string();

        let externalized = externalize_media_content_for_storage(
            &session_id,
            vec![MCPContent::Image {
                data: Some(raw_png_b64.to_string()),
                uri: Some(mutable_uri.clone()),
                mime_type: "image/png".to_string(),
            }],
        )
        .await
        .expect("externalize should snapshot mutable workspace media");

        match &externalized[0] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert!(data.is_none());
                assert_eq!(mime_type, "image/png");
                let uri = uri.as_deref().expect("snapshot uri");
                assert_ne!(uri, mutable_uri, "mutable workspace URI must not be reused");
                let snapshot_path = Url::parse(uri).unwrap().to_file_path().unwrap();
                let media_dir = workspace_dir.join(TOOL_RESULT_MEDIA_DIR);
                assert!(
                    snapshot_path.starts_with(&media_dir),
                    "snapshot {} must live under {}",
                    snapshot_path.display(),
                    media_dir.display()
                );
                // Content-addressed name: the file stores exactly the inline bytes.
                let stored = fs::read(&snapshot_path).unwrap();
                assert_eq!(
                    stored,
                    general_purpose::STANDARD.decode(raw_png_b64).unwrap()
                );
            }
            other => panic!("expected externalized Image, got {other:?}"),
        }

        let _ = fs::remove_dir_all(manager.get_session_workspace_dir_by_id(&session_id));
    }

    #[tokio::test]
    async fn externalize_stores_inline_video_under_the_media_dir() {
        // #3757: inline video data is snapshotted content-addressed under
        // `.libragent/tool-results/media/` with a video extension, and stored
        // as a `file://` URI without the inline bytes.
        let session_id = format!("test-media-video-{}", uuid::Uuid::new_v4());
        let raw_mp4_b64 = general_purpose::STANDARD.encode(b"fake-mp4-bytes");
        let manager = crate::session::get_session_manager().expect("session manager");

        let externalized = externalize_media_content_for_storage(
            &session_id,
            vec![MCPContent::Video {
                data: Some(raw_mp4_b64),
                uri: None,
                mime_type: "video/mp4".to_string(),
            }],
        )
        .await
        .expect("externalize should snapshot inline video");

        match &externalized[0] {
            MCPContent::Video {
                data,
                uri,
                mime_type,
            } => {
                assert!(data.is_none());
                assert_eq!(mime_type, "video/mp4");
                let uri = uri.as_deref().expect("snapshot uri");
                let snapshot_path = Url::parse(uri).unwrap().to_file_path().unwrap();
                let workspace_dir = manager.get_session_workspace_dir_by_id(&session_id);
                let media_dir = workspace_dir.join(TOOL_RESULT_MEDIA_DIR);
                assert!(
                    snapshot_path.starts_with(&media_dir),
                    "snapshot {} must live under {}",
                    snapshot_path.display(),
                    media_dir.display()
                );
                assert!(
                    snapshot_path.to_string_lossy().ends_with(".mp4"),
                    "video snapshot must use a video extension: {}",
                    snapshot_path.display()
                );
                let stored = fs::read(&snapshot_path).unwrap();
                assert_eq!(stored, b"fake-mp4-bytes");
            }
            other => panic!("expected externalized Video, got {other:?}"),
        }

        let _ = fs::remove_dir_all(manager.get_session_workspace_dir_by_id(&session_id));
    }
}
