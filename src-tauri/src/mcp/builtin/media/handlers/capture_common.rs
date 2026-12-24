//! Shared capture logic for `media__captureScreen`: parameter parsing, region
//! cropping, payload assembly, and result building.
//!
//! Used by the host path (`xcap`, GUI builds) and the container path (`scrot`
//! via `docker exec`, #3772) so both report identical error text and return
//! identical content items and `structured_content` keys.

use base64::{engine::general_purpose, Engine as _};
use image::{ImageFormat, RgbaImage};
use serde_json::Value;

use super::fetch::MAX_BYTES;
use crate::mcp::builtin::error_guidance::ErrorCategory;
use crate::mcp::types::{MCPContent, MCPResult};

/// Error type shared by both capture paths: `(category, message)`.
pub(super) type ScreenCaptureError = (ErrorCategory, String);

/// Encode an RGBA frame as PNG bytes.
///
/// Shared between `media__captureScreen` and the debug E2E control-plane
/// window screenshot route (#2902).
pub fn encode_rgba_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut png_bytes = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png_bytes, ImageFormat::Png)
        .map_err(|e| format!("Failed to encode screenshot as PNG: {e}"))?;
    Ok(png_bytes.into_inner())
}

/// Encode PNG bytes as standard Base64.
///
/// Shared between `media__captureScreen` and the debug E2E control-plane
/// window screenshot route (#2902).
pub fn encode_png_base64(png_bytes: &[u8]) -> String {
    general_purpose::STANDARD.encode(png_bytes)
}

pub(super) fn screen_capture_guidance() -> Vec<String> {
    vec![
        "Verify that 'display_index' corresponds to an active monitor (use 0 for primary display).".to_string(),
        "If capturing a region, ensure 'x', 'y', 'width', and 'height' are all specified and within the captured monitor image bounds (image-local to that monitor).".to_string(),
        "Check operating system screen recording permissions (e.g. macOS System Settings > Privacy & Security, or Wayland compositor permissions).".to_string(),
        "Omit region coordinates to capture the entire display.".to_string(),
        "Click with desktop__computerControl using the same display_index and raw image-pixel x/y from this screenshot (do not divide by DPI/scale_factor). Pass width_scale/height_scale from the capture when present — omitted scales default to 1.0.".to_string(),
    ]
}

/// Parsed and validated `captureScreen` args (shared by both capture paths).
#[derive(Debug)]
pub(super) struct ParsedCaptureParams {
    pub display_index: usize,
    pub region: Option<(i32, i32, u32, u32)>,
}

/// Validate `display_index` and the optional region parameters. Error text is
/// identical to the historical host-path messages.
pub(super) fn parse_capture_params(
    args: &Value,
) -> Result<ParsedCaptureParams, ScreenCaptureError> {
    // 1. Validate display_index
    let display_index = if let Some(val) = args.get("display_index") {
        if let Some(i) = val.as_i64() {
            if i < 0 {
                return Err((
                    ErrorCategory::InvalidInput,
                    format!("Parameter 'display_index' must be a non-negative integer, got {i}."),
                ));
            }
            i as usize
        } else {
            return Err((
                ErrorCategory::InvalidInput,
                "Parameter 'display_index' must be an integer.".to_string(),
            ));
        }
    } else {
        0
    };

    // 2. Validate region coordinates
    let has_x = args.get("x").is_some();
    let has_y = args.get("y").is_some();
    let has_w = args.get("width").is_some();
    let has_h = args.get("height").is_some();

    let region = if has_x || has_y || has_w || has_h {
        if !(has_x && has_y && has_w && has_h) {
            return Err((
                ErrorCategory::InvalidInput,
                "Incomplete region parameters. When capturing a specific area, all four parameters ('x', 'y', 'width', 'height') must be provided.".to_string(),
            ));
        }

        let x = match args.get("x").and_then(|v| v.as_i64()) {
            Some(v) if v >= i32::MIN as i64 && v <= i32::MAX as i64 => v as i32,
            _ => {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Parameter 'x' must be a valid 32-bit integer coordinate.".to_string(),
                ));
            }
        };

        let y = match args.get("y").and_then(|v| v.as_i64()) {
            Some(v) if v >= i32::MIN as i64 && v <= i32::MAX as i64 => v as i32,
            _ => {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Parameter 'y' must be a valid 32-bit integer coordinate.".to_string(),
                ));
            }
        };

        let width = match args.get("width").and_then(|v| v.as_i64()) {
            Some(v) if v > 0 && v <= u32::MAX as i64 => v as u32,
            _ => {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Parameter 'width' must be a positive integer (greater than 0).".to_string(),
                ));
            }
        };

        let height = match args.get("height").and_then(|v| v.as_i64()) {
            Some(v) if v > 0 && v <= u32::MAX as i64 => v as u32,
            _ => {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Parameter 'height' must be a positive integer (greater than 0).".to_string(),
                ));
            }
        };

        Some((x, y, width, height))
    } else {
        None
    };

    Ok(ParsedCaptureParams {
        display_index,
        region,
    })
}

/// Display facts used for cropping, origin math, and the result payload.
///
/// Host path: from `xcap::Monitor`. Container path (#3772): the virtual
/// display has origin (0, 0), no DPI scaling, and `monitor_width/height` equal
/// to the captured image size — so scales compute to 1.0 and origins to the
/// region x/y, exactly as the issue specifies.
pub(super) struct CaptureScope {
    pub display_index: usize,
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub monitor_width: u32,
    pub monitor_height: u32,
    pub scale_factor: f32,
}

/// Successful capture payload returned from the blocking worker.
pub(super) struct ScreenCapturePayload {
    pub png_data: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub target_desc: String,
    /// Absolute virtual-desktop X of image pixel (0, 0).
    pub origin_x: i32,
    /// Absolute virtual-desktop Y of image pixel (0, 0).
    pub origin_y: i32,
    /// Multiply image-local X by this to convert to absolute delta (`monitor_w / image_w`).
    pub width_scale: f64,
    /// Multiply image-local Y by this to convert to absolute delta (`monitor_h / image_h`).
    pub height_scale: f64,
    pub scale_factor: f32,
    pub monitor_width: u32,
    pub monitor_height: u32,
}

/// Crop the region (or take the full image), compute origins and scales,
/// encode PNG, and apply the size limit. Shared by both capture paths so the
/// region rules, error text, and payload math are one source of truth.
pub(super) fn finish_capture(
    mut full_image: RgbaImage,
    region: Option<(i32, i32, u32, u32)>,
    scope: &CaptureScope,
) -> Result<ScreenCapturePayload, ScreenCaptureError> {
    let full_w = full_image.width().max(1);
    let full_h = full_image.height().max(1);
    let display_index = scope.display_index;
    let width_scale = scope.monitor_width as f64 / full_w as f64;
    let height_scale = scope.monitor_height as f64 / full_h as f64;

    let (image, desc, origin_x, origin_y) = match region {
        Some((x, y, w, h)) => {
            if x < 0
                || y < 0
                || (x as u32).saturating_add(w) > full_w
                || (y as u32).saturating_add(h) > full_h
            {
                return Err((
                    ErrorCategory::InvalidInput,
                    format!(
                        "Screen area ({x}, {y}, {w}x{h}) exceeds monitor image bounds ({full_w}x{full_h}) on display {display_index}. Region x/y are image-local (0,0 = top-left of this monitor capture), not virtual-desktop absolute."
                    ),
                ));
            }

            let cropped =
                image::imageops::crop(&mut full_image, x as u32, y as u32, w, h).to_image();
            let origin_x = scope.monitor_x + ((x as f64) * width_scale).round() as i32;
            let origin_y = scope.monitor_y + ((y as f64) * height_scale).round() as i32;
            (
                cropped,
                format!(
                    "Screen area image-local ({x}, {y}, {w}x{h}) on display {display_index}; absolute origin ({origin_x}, {origin_y})"
                ),
                origin_x,
                origin_y,
            )
        }
        None => (
            full_image,
            format!(
                "Display {display_index} image ({full_w}x{full_h}); absolute origin ({}, {}); monitor size {}x{}",
                scope.monitor_x, scope.monitor_y, scope.monitor_width, scope.monitor_height
            ),
            scope.monitor_x,
            scope.monitor_y,
        ),
    };

    let width = image.width();
    let height = image.height();

    let data = encode_rgba_png(&image).map_err(|msg| (ErrorCategory::OperationFailed, msg))?;
    if data.len() > MAX_BYTES {
        return Err((
            ErrorCategory::OperationFailed,
            format!(
                "Captured screenshot size ({:.1} MB) exceeds maximum allowed payload of {} MB.",
                data.len() as f64 / (1024.0 * 1024.0),
                MAX_BYTES / (1024 * 1024)
            ),
        ));
    }

    Ok(ScreenCapturePayload {
        png_data: data,
        width,
        height,
        target_desc: desc,
        origin_x,
        origin_y,
        width_scale,
        height_scale,
        scale_factor: scope.scale_factor,
        monitor_width: scope.monitor_width,
        monitor_height: scope.monitor_height,
    })
}

/// Assemble the tool result: text item, image item (`file://` URI when the
/// workspace persists it), and `structured_content`. Identical for both
/// capture paths (#3772).
pub(super) fn build_capture_result(
    payload: ScreenCapturePayload,
    display_index: usize,
    workspace_dir: &std::path::Path,
    session_id: &str,
) -> MCPResult {
    let byte_len = payload.png_data.len();
    let size_kb = byte_len / 1024;
    let base64_data = encode_png_base64(&payload.png_data);

    // Persist to temp file for efficient download (avoids re-sending base64 over IPC)
    let file_uri =
        super::persist_media_to_temp_file(workspace_dir, session_id, &payload.png_data, "png")
            .map_err(|e| {
                log::warn!("Failed to persist screen capture to temp file: {e}");
                e
            })
            .ok();

    let ScreenCapturePayload {
        png_data: _,
        width,
        height,
        target_desc,
        origin_x,
        origin_y,
        width_scale,
        height_scale,
        scale_factor,
        monitor_width,
        monitor_height,
    } = payload;

    MCPResult {
        content: Some(vec![
            MCPContent::Text {
                text: format!(
                    "✓ Screenshot captured ({width}x{height}, {size_kb} KB, image/png)\n\n\
                     Target: {target_desc}\n\n\
                     To click a point you see in this image, call desktop__computerControl with \
                     display_index={display_index}, the image-pixel x/y (0,0 = top-left of this image), \
                     width_scale={width_scale}, height_scale={height_scale}. \
                     Do not divide coordinates by scale_factor/DPI — pass raw image pixels. \
                     Conversion to absolute screen coordinates is done by the desktop tool.\n\
                     Cropped-capture origin (if needed): origin_x={origin_x}, origin_y={origin_y}."
                ),
            },
            MCPContent::Image {
                data: Some(base64_data),
                uri: file_uri,
                mime_type: "image/png".to_string(),
            },
        ]),
        structured_content: Some(serde_json::json!({
            "display_index": display_index,
            "width": width,
            "height": height,
            "bytes": byte_len,
            "mime_type": "image/png",
            "origin_x": origin_x,
            "origin_y": origin_y,
            "width_scale": width_scale,
            "height_scale": height_scale,
            "scale_factor": scale_factor,
            "monitor_width": monitor_width,
            "monitor_height": monitor_height,
            "coordinate_space": "image_local"
        })),
        is_error: Some(false),
    }
}
