//! `data:` URI payload extraction with RFC 2397 base64 detection.

/// Returns the payload of a `data:` URI only when its header carries the
/// `;base64` parameter (case-insensitive, RFC 2397). Plain-text `data:` URIs
/// such as `data:image/svg+xml,<svg/>` must not be treated as base64.
pub(super) fn extract_data_uri_base64(uri: &str) -> Option<String> {
    let (header, base64) = uri.split_once(',')?;
    if !header.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let trimmed = base64.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_uri_payload_requires_base64_header() {
        assert_eq!(
            extract_data_uri_base64("data:image/png;base64,aGk="),
            Some("aGk=".to_string())
        );
        assert_eq!(
            extract_data_uri_base64("data:image/png;BASE64,aGk="),
            Some("aGk=".to_string())
        );
        assert_eq!(extract_data_uri_base64("data:image/svg+xml,<svg/>"), None);
        assert_eq!(extract_data_uri_base64("data:image/png;base64,"), None);
        assert_eq!(extract_data_uri_base64("data:image/png"), None);
    }
}
