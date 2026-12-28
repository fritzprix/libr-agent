//! MIME detection helpers for media URLs and local paths.

use std::path::Path;

/// Detect image MIME type from a file extension.
pub(super) fn image_mime_from_ext(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        "ico" => Some("image/x-icon"),
        _ => None,
    }
}

/// Detect audio MIME type from a file extension.
pub(super) fn audio_mime_from_ext(ext: &str) -> Option<&'static str> {
    match ext.to_lowercase().as_str() {
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "ogg" => Some("audio/ogg"),
        "aac" => Some("audio/aac"),
        "flac" => Some("audio/flac"),
        "webm" => Some("audio/webm"),
        "m4a" => Some("audio/mp4"),
        _ => None,
    }
}

/// Extract the file extension from a URL path or local path string.
pub(super) fn ext_from_url_path(url: &str) -> Option<String> {
    // Strip query string and fragment before extracting extension.
    let path_part = url.split('?').next().unwrap_or(url);
    let path_part = path_part.split('#').next().unwrap_or(path_part);
    Path::new(path_part)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
}

/// Detect the image format from magic bytes, independent of extension or HTTP
/// header (#3858). A WebP saved with a `.jpg` extension must not be tagged
/// `image/jpeg`: the provider then rejects the mismatched payload, and the
/// media-assist fallback used to read that single failure as a route-wide
/// vision rejection.
pub(super) fn sniff_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return Some("image/x-icon");
    }
    // SVG is text: a BOM, whitespace, an XML declaration, or a DOCTYPE may
    // precede the `<svg` root, so scan the head instead of one exact prefix.
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    if head
        .trim_start_matches('\u{feff}')
        .trim_start()
        .to_ascii_lowercase()
        .contains("<svg")
    {
        return Some("image/svg+xml");
    }
    None
}

/// Detect the audio format from magic bytes (#3858). See [`sniff_image_mime`].
pub(super) fn sniff_audio_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Some("audio/wav");
    }
    if bytes.starts_with(b"OggS") {
        return Some("audio/ogg");
    }
    if bytes.starts_with(b"fLaC") {
        return Some("audio/flac");
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0)
    {
        return Some("audio/mpeg");
    }
    // ISO base media (M4A, MP4): box size, then the `ftyp` type.
    if bytes.len() >= 8 && &bytes[4..8] == b"ftyp" {
        return Some("audio/mp4");
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        return Some("audio/webm");
    }
    None
}

/// Determine the MIME type for an image (#3858): magic bytes win over the
/// HTTP `Content-Type` header, which wins over the file extension. A file
/// saved with the wrong extension or a lying header no longer mislabels the
/// payload.
pub(super) fn resolve_image_mime(
    url: &str,
    content_type_header: Option<&str>,
    bytes: Option<&[u8]>,
) -> Option<String> {
    if let Some(mime) = bytes.and_then(sniff_image_mime) {
        return Some(mime.to_string());
    }
    // Then the HTTP Content-Type header when it is present and specific.
    if let Some(ct) = content_type_header {
        let ct = ct.split(';').next().unwrap_or(ct).trim().to_lowercase();
        if ct.starts_with("image/") {
            return Some(ct);
        }
    }
    // Fall back to file extension.
    ext_from_url_path(url).and_then(|ext| image_mime_from_ext(&ext).map(|s| s.to_string()))
}

/// Determine the MIME type for audio (#3858). Same priority order as
/// [`resolve_image_mime`]: magic bytes → header → extension.
pub(super) fn resolve_audio_mime(
    url: &str,
    content_type_header: Option<&str>,
    bytes: Option<&[u8]>,
) -> Option<String> {
    if let Some(mime) = bytes.and_then(sniff_audio_mime) {
        return Some(mime.to_string());
    }
    if let Some(ct) = content_type_header {
        let ct = ct.split(';').next().unwrap_or(ct).trim().to_lowercase();
        if ct.starts_with("audio/") {
            return Some(ct);
        }
    }
    ext_from_url_path(url).and_then(|ext| audio_mime_from_ext(&ext).map(|s| s.to_string()))
}

/// True when the path/URL extension looks like a video container (not audio).
///
/// Used to tailor `listenContent` recovery — `webm` is omitted because it is a
/// supported audio extension for this tool.
pub(super) fn looks_like_video_path(url: &str) -> bool {
    matches!(
        ext_from_url_path(url).as_deref(),
        Some("mp4" | "mkv" | "mov" | "avi" | "m4v" | "mpeg" | "mpg" | "wmv")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_like_video_path_detects_common_containers() {
        assert!(looks_like_video_path("/app/video.mp4"));
        assert!(looks_like_video_path("clip.MKV?x=1"));
        assert!(!looks_like_video_path("/app/audio.wav"));
        assert!(!looks_like_video_path("/app/clip.webm")); // audio-capable for listenContent
    }

    fn webp_bytes() -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&[0x24, 0x00, 0x00, 0x00]);
        v.extend_from_slice(b"WEBPVP8 ");
        v
    }

    fn wav_bytes() -> Vec<u8> {
        let mut v = b"RIFF".to_vec();
        v.extend_from_slice(&[0x24, 0x00, 0x00, 0x00]);
        v.extend_from_slice(b"WAVEfmt ");
        v
    }

    /// #3858: every supported image format is detected from its magic bytes.
    #[test]
    fn sniff_image_mime_detects_formats_by_magic_bytes() {
        assert_eq!(sniff_image_mime(&webp_bytes()), Some("image/webp"));
        assert_eq!(
            sniff_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(
            sniff_image_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            Some("image/png")
        );
        assert_eq!(sniff_image_mime(b"GIF89a...."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"GIF87a...."), Some("image/gif"));
        assert_eq!(sniff_image_mime(b"BM6\x00\x00"), Some("image/bmp"));
        assert_eq!(
            sniff_image_mime(&[0x00, 0x00, 0x01, 0x00]),
            Some("image/x-icon")
        );
        assert_eq!(
            sniff_image_mime(b"<?xml version=\"1.0\"?><svg xmlns=\"x\"/>"),
            Some("image/svg+xml")
        );
        assert_eq!(
            sniff_image_mime("\u{feff}<svg/>".as_bytes()),
            Some("image/svg+xml")
        );
        assert_eq!(sniff_image_mime(b"plain text, not an image"), None);
        assert_eq!(sniff_image_mime(&[]), None);
    }

    /// #3858: every supported audio format is detected from its magic bytes.
    #[test]
    fn sniff_audio_mime_detects_formats_by_magic_bytes() {
        assert_eq!(sniff_audio_mime(&wav_bytes()), Some("audio/wav"));
        assert_eq!(sniff_audio_mime(b"OggS...."), Some("audio/ogg"));
        assert_eq!(sniff_audio_mime(b"fLaC...."), Some("audio/flac"));
        assert_eq!(sniff_audio_mime(b"ID3\x04...."), Some("audio/mpeg"));
        // Bare MPEG frame sync word without an ID3 tag.
        assert_eq!(
            sniff_audio_mime(&[0xFF, 0xFB, 0x90, 0x00]),
            Some("audio/mpeg")
        );
        // M4A/MP4: box size then `ftyp`.
        assert_eq!(
            sniff_audio_mime(&[
                0x00, 0x00, 0x00, 0x18, b'f', b't', b'y', b'p', b'M', b'4', b'A', b' '
            ]),
            Some("audio/mp4")
        );
        assert_eq!(
            sniff_audio_mime(&[0x1A, 0x45, 0xDF, 0xA3, 0x81]),
            Some("audio/webm")
        );
        assert_eq!(sniff_audio_mime(b"plain text, not audio"), None);
    }

    /// #3858: magic bytes override a misleading extension and header — the
    /// WebP-saved-as-`.jpg` case from the production log. Unrecognized bytes
    /// fall back to header, then extension.
    #[test]
    fn resolve_image_mime_prefers_magic_bytes_then_header_then_extension() {
        assert_eq!(
            resolve_image_mime("/app/photo.jpg", Some("image/jpeg"), Some(&webp_bytes()))
                .as_deref(),
            Some("image/webp"),
            "WebP bytes with a .jpg extension and a lying header must resolve to image/webp"
        );
        assert_eq!(
            resolve_image_mime(
                "/app/photo.jpg",
                Some("image/png"),
                Some(&[0xFF, 0xD8, 0xFF, 0xE0])
            )
            .as_deref(),
            Some("image/jpeg"),
            "JPEG bytes must override both extension and header"
        );
        // No bytes: header wins over extension.
        assert_eq!(
            resolve_image_mime("/app/photo.jpg", Some("image/png"), None).as_deref(),
            Some("image/png")
        );
        // No bytes, no header: extension.
        assert_eq!(
            resolve_image_mime("/app/photo.png", None, None).as_deref(),
            Some("image/png")
        );
        // Unrecognized bytes fall back to header, then extension.
        assert_eq!(
            resolve_image_mime("/app/photo.jpg", Some("image/gif"), Some(b"junk bytes")).as_deref(),
            Some("image/gif")
        );
        assert_eq!(
            resolve_image_mime("/app/photo.jpg", None, Some(b"junk bytes")).as_deref(),
            Some("image/jpeg")
        );
    }

    /// #3858: audio resolution follows the same priority order.
    #[test]
    fn resolve_audio_mime_prefers_magic_bytes_then_header_then_extension() {
        assert_eq!(
            resolve_audio_mime("/app/clip.mp3", Some("audio/mpeg"), Some(&wav_bytes())).as_deref(),
            Some("audio/wav"),
            "WAV bytes named .mp3 with a lying header must resolve to audio/wav"
        );
        assert_eq!(
            resolve_audio_mime("/app/clip.mp3", Some("audio/mpeg"), None).as_deref(),
            Some("audio/mpeg")
        );
        assert_eq!(
            resolve_audio_mime("/app/clip.flac", None, None).as_deref(),
            Some("audio/flac")
        );
        assert_eq!(
            resolve_audio_mime("/app/clip.mp3", Some("audio/ogg"), Some(b"junk bytes")).as_deref(),
            Some("audio/ogg")
        );
        assert_eq!(
            resolve_audio_mime("/app/clip.mp3", None, Some(b"junk bytes")).as_deref(),
            Some("audio/mpeg")
        );
    }
}
