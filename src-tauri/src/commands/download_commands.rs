/// File download commands
///
/// This module contains commands for downloading files and creating ZIP archives
/// from the workspace.
use crate::commands::markdown_pdf::{
    build_markdown_pdf, build_markdown_pdf_with_embeds, PdfEmbeddedImage,
};
use crate::commands::workspace_commands::resolve_workspace_scoped_file_path;
use crate::services::FileExportService;
use crate::session::get_session_manager;
use base64::{engine::general_purpose, Engine as _};
use std::path::Path;
use tauri_plugin_dialog::DialogExt;

fn infer_extension_from_mime_type(mime_type: &str) -> &str {
    match mime_type {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "bin",
    }
}

async fn resolve_save_dialog_path(
    app_handle: tauri::AppHandle,
    file_name: &str,
) -> Result<Option<std::path::PathBuf>, String> {
    // E2E test hook (#2903): when the debug control plane armed a picker
    // override, resolve the dialog with it instead of waiting for a human.
    match crate::e2e_picker::take_picker_override() {
        Some(crate::e2e_picker::PickerOverride::Cancel) => return Ok(None),
        Some(crate::e2e_picker::PickerOverride::Path { path }) => {
            return Ok(Some(std::path::PathBuf::from(path)));
        }
        None => {}
    }

    let (tx, rx) = tokio::sync::oneshot::channel::<Result<Option<std::path::PathBuf>, String>>();

    app_handle
        .dialog()
        .file()
        .set_file_name(file_name)
        .save_file(move |file_path_opt| {
            let path_result = match file_path_opt {
                Some(save_path) => save_path
                    .into_path()
                    .map(Some)
                    .map_err(|e| format!("Failed to convert file path: {e}")),
                None => Ok(None),
            };

            let _ = tx.send(path_result);
        });

    // Save dialogs are user-paced; allow several minutes before timing out.
    match tokio::time::timeout(std::time::Duration::from_secs(300), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("Internal communication error".to_string()),
        Err(_) => Err("Dialog timeout - please try again".to_string()),
    }
}

pub(crate) async fn save_bytes_via_dialog(
    app_handle: tauri::AppHandle,
    file_name: String,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let Some(path_buf) = resolve_save_dialog_path(app_handle, &file_name).await? else {
        return Ok("Download cancelled by user".to_string());
    };

    tokio::fs::write(&path_buf, &bytes)
        .await
        .map_err(|e| format!("Failed to save file: {e}"))?;

    log::info!("File downloaded successfully to: {path_buf:?}");
    Ok(path_buf.to_string_lossy().into_owned())
}

/// Stream a workspace-scoped file directly to `dest_path` without buffering
/// the entire file in memory (#3184).
/// One owner of the regular-file rule for scoped media sources (#3184):
/// checked before the save dialog opens and again before the stream copy.
async fn ensure_regular_file(source_path: &Path) -> Result<(), String> {
    let metadata = tokio::fs::metadata(source_path).await.map_err(|e| {
        format!(
            "Failed to read local media '{}': {e}",
            source_path.display()
        )
    })?;
    if !metadata.is_file() {
        return Err(format!(
            "Local media '{}' is not a regular file",
            source_path.display()
        ));
    }
    Ok(())
}

async fn copy_scoped_file_to_destination(
    source_path: &Path,
    dest_path: &Path,
) -> Result<(), String> {
    ensure_regular_file(source_path).await?;

    tokio::fs::copy(source_path, dest_path)
        .await
        .map_err(|e| format!("Failed to save file: {e}"))?;
    Ok(())
}

async fn save_file_via_dialog(
    app_handle: tauri::AppHandle,
    file_name: String,
    source_path: &Path,
) -> Result<String, String> {
    // Fail before the dialog opens; the copy path re-checks through the same helper.
    ensure_regular_file(source_path).await?;

    let Some(path_buf) = resolve_save_dialog_path(app_handle, &file_name).await? else {
        return Ok("Download cancelled by user".to_string());
    };

    copy_scoped_file_to_destination(source_path, &path_buf).await?;

    log::info!("File downloaded successfully to: {path_buf:?}");
    Ok(path_buf.to_string_lossy().into_owned())
}

/// Downloads a single file from the current session's workspace.
#[tauri::command]
pub async fn download_workspace_file(
    app_handle: tauri::AppHandle,
    session_id: String,
    file_path: String,
) -> Result<String, String> {
    let exported_file = FileExportService::read_file_content(&session_id, &file_path).await?;
    save_bytes_via_dialog(app_handle, exported_file.filename, exported_file.content).await
}

/// Exports a selection of workspace files as a single ZIP archive and prompts for download.
#[tauri::command]
pub async fn export_and_download_zip(
    app_handle: tauri::AppHandle,
    session_id: String,
    files: Vec<String>,
    package_name: String,
) -> Result<String, String> {
    let exported_file =
        FileExportService::create_zip_export(&session_id, files, &package_name).await?;
    save_bytes_via_dialog(app_handle, exported_file.filename, exported_file.content).await
}

/// Downloads media via native Save File dialog.
///
/// **Recommended usage to avoid large IPC payloads:**
/// - For media from Rust tools (screenshots, screen captures): tool results include an
///   MCP `uri` (`file://…`). Pass that as `fileUrl` to avoid re-shipping base64 over IPC.
/// - For small user uploads or clipboard images: use `dataBase64` directly.
/// - For workspace files: use `fileUrl` directly.
#[tauri::command]
pub async fn download_media_file(
    app_handle: tauri::AppHandle,
    session_id: Option<String>,
    file_name: Option<String>,
    mime_type: String,
    data_base64: Option<String>,
    file_url: Option<String>,
) -> Result<String, String> {
    let resolved_file_name = file_name.unwrap_or_else(|| {
        format!(
            "image-{}.{}",
            chrono::Utc::now().timestamp_millis(),
            infer_extension_from_mime_type(&mime_type)
        )
    });

    match (data_base64, file_url) {
        (Some(base64), None) => {
            let bytes = general_purpose::STANDARD
                .decode(base64)
                .map_err(|e| format!("Invalid media base64 payload: {e}"))?;
            save_bytes_via_dialog(app_handle, resolved_file_name, bytes).await
        }
        (None, Some(url)) => {
            let parsed =
                url::Url::parse(&url).map_err(|e| format!("Invalid file URL format: {e}"))?;

            if parsed.scheme() != "file" {
                return Err(format!(
                    "download_media_file only supports file:// URLs, got: {}",
                    parsed.scheme()
                ));
            }

            let session_id = session_id.ok_or_else(|| {
                "sessionId is required when downloading media from file:// URLs".to_string()
            })?;
            let file_path = parsed
                .to_file_path()
                .map_err(|_| "URL cannot be converted to a local file path".to_string())?;
            let session_manager = get_session_manager()?;
            let workspace_dir =
                crate::session::resolve_session_workspace_dir(session_manager, &session_id).await?;
            let scoped_path =
                resolve_workspace_scoped_file_path(&file_path, &workspace_dir).await?;
            save_file_via_dialog(app_handle, resolved_file_name, &scoped_path).await
        }
        (Some(_), Some(_)) => Err("Provide either dataBase64 or fileUrl, not both".to_string()),
        (None, None) => Err("Either dataBase64 or fileUrl is required".to_string()),
    }
}

/// Saves arbitrary binary bytes via the native Save File dialog.
#[tauri::command]
pub async fn download_binary_file(
    app_handle: tauri::AppHandle,
    file_name: String,
    data_base64: String,
) -> Result<String, String> {
    if file_name.trim().is_empty() {
        return Err("fileName is required".to_string());
    }

    let bytes = general_purpose::STANDARD
        .decode(data_base64)
        .map_err(|e| format!("Invalid base64 payload: {e}"))?;

    save_bytes_via_dialog(app_handle, file_name, bytes).await
}

/// Saves UTF-8 text content via the native Save File dialog.
#[tauri::command]
pub async fn download_text_file(
    app_handle: tauri::AppHandle,
    file_name: String,
    content: String,
) -> Result<String, String> {
    if file_name.trim().is_empty() {
        return Err("fileName is required".to_string());
    }

    save_bytes_via_dialog(app_handle, file_name, content.into_bytes()).await
}

/// Renders Markdown to PDF via `markdown2pdf` (github theme) and saves via dialog.
///
/// Optional `embedded_images` are PNGs referenced from Markdown via
/// `libragent-pdf-embed:N` (frontend Mermaid preprocess). LaTeX `$` / `$$`
/// is handled by markdown2pdf's built-in TeX engine — no frontend images.
#[tauri::command]
pub async fn download_text_pdf(
    app_handle: tauri::AppHandle,
    file_name: String,
    content: String,
    title: Option<String>,
    embedded_images: Option<Vec<PdfEmbeddedImage>>,
) -> Result<String, String> {
    if file_name.trim().is_empty() {
        return Err("fileName is required".to_string());
    }

    // Title is unused — export is body-only Markdown (no role/document chrome).
    let _ = title;
    let embeds = embedded_images.unwrap_or_default();

    let bytes = tokio::task::spawn_blocking(move || {
        if embeds.is_empty() {
            build_markdown_pdf(&content)
        } else {
            build_markdown_pdf_with_embeds(&content, &embeds)
        }
    })
    .await
    .map_err(|e| format!("PDF generation task failed: {e}"))??;

    let resolved_name = if Path::new(&file_name)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
    {
        file_name
    } else {
        format!("{file_name}.pdf")
    };

    save_bytes_via_dialog(app_handle, resolved_name, bytes).await
}

#[cfg(test)]
mod streaming_download_tests {
    use super::copy_scoped_file_to_destination;
    use tempfile::tempdir;

    #[tokio::test]
    async fn copy_scoped_file_to_destination_streams_bytes_to_target() {
        let dir = tempdir().expect("temp dir");
        let src = dir.path().join("media.bin");
        let dst = dir.path().join("saved.bin");
        tokio::fs::write(&src, b"streamed-payload")
            .await
            .expect("write source");

        copy_scoped_file_to_destination(&src, &dst)
            .await
            .expect("copy should succeed");

        let copied = tokio::fs::read(&dst).await.expect("read destination");
        assert_eq!(copied, b"streamed-payload");
    }

    #[tokio::test]
    async fn copy_scoped_file_to_destination_rejects_directory_source() {
        let dir = tempdir().expect("temp dir");
        let dst = dir.path().join("saved.bin");

        let err = copy_scoped_file_to_destination(dir.path(), &dst)
            .await
            .expect_err("directory must be rejected");
        assert!(err.contains("not a regular file"), "{err}");
    }
}
