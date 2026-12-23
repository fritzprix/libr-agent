//! Per-video byte cap for outbound requests (#3758).
//!
//! Hydration inlines `file://` video bytes as base64 before send, and both
//! hosted providers and the MediaAssist plugin bound inline media size (the
//! plugin rejects input over its 20 MiB cap). A video larger than
//! [`MAX_INLINE_VIDEO_BYTES`] is converted to text by the host plugin — or
//! replaced with the media-assist placeholder when no plugin can run —
//! before hydration reads it, so oversized videos never reach the provider.

use crate::agent::llm::rust_executor::media_assist_fallback::{
    convert_part_with_plugin, is_video_part, messages_have_video_parts, video_plugin_base_dir,
    video_strip_placeholder,
};
use crate::mcp::types::MCPContent;
use crate::models::chat::Message;
use std::path::Path;

use super::hydration::resolve_workspace_dir_for_session;

/// Decoded size above which a video part is converted or stripped before
/// send (#3758).
///
/// Hydration inlines video bytes as base64 (~4/3 inflation), and the
/// MediaAssist plugin rejects inline input over its 20 MiB cap
/// (`media_assist::MAX_INPUT_BYTES`). 14 MiB of raw video stays under that
/// cap (~18.7 MiB encoded) while bounding what the prompt carries; anything
/// larger is converted to text before hydration reads it.
pub(crate) const MAX_INLINE_VIDEO_BYTES: usize = 14 * 1024 * 1024;

/// Replace video parts larger than [`MAX_INLINE_VIDEO_BYTES`] with text
/// (#3758). Each oversized video goes through the same plugin conversion as
/// [`convert_video_parts_to_text`](crate::agent::llm::rust_executor::media_assist_fallback::convert_video_parts_to_text);
/// when no plugin may run or the plugin cannot convert it, the media-assist
/// placeholder text replaces it. Smaller videos, images, audio, and videos
/// of unknown size stay untouched.
pub(crate) async fn cap_oversized_video_parts(
    messages: &[Message],
    session_id: &str,
) -> Vec<Message> {
    if !messages_have_video_parts(messages) {
        return messages.to_vec();
    }
    let workspace_dir = resolve_workspace_dir_for_session(session_id).await;
    let plugin_base_dir = video_plugin_base_dir(session_id).await;
    cap_oversized_video_parts_with(
        messages,
        workspace_dir.as_deref(),
        plugin_base_dir.as_deref(),
    )
    .await
}

/// [`cap_oversized_video_parts`] with explicit dirs, for callers that already
/// resolved them and for tests. `plugin_base_dir: None` (Docker isolation or
/// no session manager) means oversized videos are replaced with the
/// media-assist placeholder without a plugin attempt.
pub(crate) async fn cap_oversized_video_parts_with(
    messages: &[Message],
    workspace_dir: Option<&Path>,
    plugin_base_dir: Option<&Path>,
) -> Vec<Message> {
    if !messages_have_video_parts(messages) {
        return messages.to_vec();
    }
    let mut result = Vec::with_capacity(messages.len());
    for message in messages {
        if !message.content.iter().any(is_video_part) {
            result.push(message.clone());
            continue;
        }
        let mut next = message.clone();
        let mut replaced = false;
        let mut capped = Vec::with_capacity(message.content.len());
        for part in &message.content {
            let oversized = match video_part_size(part, workspace_dir).await {
                Some(size) => size > MAX_INLINE_VIDEO_BYTES,
                None => false,
            };
            if !oversized {
                capped.push(part.clone());
                continue;
            }
            replaced = true;
            let converted = match plugin_base_dir {
                Some(dir) => convert_part_with_plugin(dir, part).await,
                None => None,
            };
            capped.push(MCPContent::Text {
                text: converted.unwrap_or_else(video_strip_placeholder),
            });
        }
        if replaced {
            next.content = capped;
        }
        result.push(next);
    }
    result
}

/// Decoded size of a video part when it can be determined (#3758): from the
/// inline base64 `data`, or from the file metadata of a workspace-scoped
/// `file://` URI. `None` (remote URI, missing file, outside the workspace,
/// no workspace dir) means the size is unknown and the part stays untouched.
async fn video_part_size(part: &MCPContent, workspace_dir: Option<&Path>) -> Option<usize> {
    let MCPContent::Video { data, uri, .. } = part else {
        return None;
    };
    if let Some(encoded) = data.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        return decoded_base64_len(encoded);
    }
    let raw_uri = uri.as_deref()?.trim();
    if !raw_uri.starts_with("file://") {
        return None;
    }
    let workspace_dir = workspace_dir?;
    let url = url::Url::parse(raw_uri).ok()?;
    let path = url.to_file_path().ok()?;
    let canonical = crate::commands::workspace_commands::resolve_workspace_scoped_file_path(
        &path,
        workspace_dir,
    )
    .await
    .ok()?;
    tokio::fs::metadata(canonical)
        .await
        .ok()
        .map(|meta| meta.len() as usize)
}

/// Decoded byte count of standard base64 without decoding (#3758). Exact for
/// well-formed input; `None` when the length is not a multiple of 4.
fn decoded_base64_len(encoded: &str) -> Option<usize> {
    let len = encoded.len();
    if !len.is_multiple_of(4) {
        return None;
    }
    // Standard base64 pads with at most two trailing '='.
    let padding = encoded
        .bytes()
        .rev()
        .take_while(|&byte| byte == b'=')
        .count()
        .min(2);
    Some(len / 4 * 3 - padding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::types::MCPContent;

    use crate::agent::llm::rust_executor::media_hydration::test_support::make_message;
    use url::Url;

    /// Install a runnable fake plugin under `{base}/harness-plugins/media-assist/v1`
    /// so `media_assist::load_status` reports it installed and `run_plugin`
    /// actually spawns it (same fixture as the `media_assist_fallback` tests).
    fn install_fake_plugin(base: &Path, script: &str) {
        let dir = base.join(crate::media_assist::PLUGIN_RELATIVE_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            serde_json::json!({
                "interfaceVersion": crate::media_assist::INTERFACE_VERSION,
                "name": "fake-assist",
                "timeoutMs": 5_000,
            })
            .to_string(),
        )
        .unwrap();
        let run_path = dir.join("run");
        std::fs::write(&run_path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&run_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn video_part(data: Option<&str>, uri: Option<String>) -> MCPContent {
        MCPContent::Video {
            data: data.map(str::to_string),
            uri,
            mime_type: "video/mp4".to_string(),
        }
    }

    fn text_parts(messages: &[Message]) -> Vec<String> {
        messages
            .iter()
            .flat_map(|m| m.content.iter())
            .filter_map(|part| match part {
                MCPContent::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// Base64 text that decodes to exactly `bytes` zero bytes: all-'A' 3-byte
    /// groups plus the standard `AA==`/`AAA=` tail for a 1- or 2-byte group.
    fn base64_of_len(bytes: usize) -> String {
        let mut s = "A".repeat(bytes / 3 * 4);
        match bytes % 3 {
            1 => s.push_str("AA=="),
            2 => s.push_str("AAA="),
            _ => {}
        }
        s
    }

    #[test]
    fn decoded_base64_len_matches_encoding() {
        assert_eq!(decoded_base64_len("AAAA"), Some(3));
        assert_eq!(decoded_base64_len("AAA="), Some(2));
        assert_eq!(decoded_base64_len("AA=="), Some(1));
        assert_eq!(decoded_base64_len(""), Some(0));
        assert_eq!(decoded_base64_len("AAA"), None);
    }

    #[tokio::test]
    async fn videos_without_size_information_stay_untouched() {
        // Remote URI and lazy part without workspace dir: size unknown.
        let messages = vec![make_message(
            "m1",
            "user",
            vec![
                video_part(None, Some("https://example.com/clip.mp4".to_string())),
                video_part(None, None),
            ],
        )];
        let capped = cap_oversized_video_parts_with(&messages, None, None).await;
        assert_eq!(capped[0].content.len(), 2);
        assert!(capped[0].content.iter().all(is_video_part));
    }

    #[tokio::test]
    async fn oversized_inline_video_is_replaced_with_placeholder() {
        // No plugin dir: the oversized video becomes the placeholder text.
        let big = base64_of_len(MAX_INLINE_VIDEO_BYTES + 3);
        let messages = vec![make_message(
            "m1",
            "user",
            vec![video_part(Some(&big), None)],
        )];
        let capped = cap_oversized_video_parts_with(&messages, None, None).await;
        assert_eq!(capped[0].content.len(), 1);
        let texts = text_parts(&capped);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Multimodal video was stripped")),
            "{texts:?}"
        );
    }

    #[tokio::test]
    async fn video_at_or_below_the_cap_stays_untouched() {
        let at_cap = base64_of_len(MAX_INLINE_VIDEO_BYTES);
        let small = base64_of_len(3);
        let messages = vec![make_message(
            "m1",
            "user",
            vec![
                video_part(Some(&at_cap), None),
                video_part(Some(&small), None),
            ],
        )];
        let capped = cap_oversized_video_parts_with(&messages, None, None).await;
        assert_eq!(capped[0].content.len(), 2);
        assert!(capped[0].content.iter().all(is_video_part));
    }

    #[tokio::test]
    async fn oversized_file_video_is_replaced_and_small_file_untouched() {
        let workspace = tempfile::tempdir().unwrap();
        let big_file = workspace.path().join("big.mp4");
        std::fs::write(&big_file, vec![0u8; MAX_INLINE_VIDEO_BYTES + 1]).unwrap();
        let small_file = workspace.path().join("small.mp4");
        std::fs::write(&small_file, vec![0u8; 1024]).unwrap();
        let messages = vec![make_message(
            "m1",
            "user",
            vec![
                video_part(
                    None,
                    Some(Url::from_file_path(&big_file).unwrap().to_string()),
                ),
                video_part(
                    None,
                    Some(Url::from_file_path(&small_file).unwrap().to_string()),
                ),
            ],
        )];
        let capped = cap_oversized_video_parts_with(&messages, Some(workspace.path()), None).await;
        // The big file became placeholder text; the small file is still video.
        assert!(capped[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Text { text } if text.contains("Multimodal video was stripped"))));
        assert!(capped[0].content.iter().any(is_video_part));
        assert_eq!(
            capped[0]
                .content
                .iter()
                .filter(|p| is_video_part(p))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn file_video_outside_the_workspace_stays_untouched() {
        // Containment fails, so the size stays unknown and the part survives.
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let big_file = outside.path().join("big.mp4");
        std::fs::write(&big_file, vec![0u8; MAX_INLINE_VIDEO_BYTES + 1]).unwrap();
        let messages = vec![make_message(
            "m1",
            "user",
            vec![video_part(
                None,
                Some(Url::from_file_path(&big_file).unwrap().to_string()),
            )],
        )];
        let capped = cap_oversized_video_parts_with(&messages, Some(workspace.path()), None).await;
        assert_eq!(capped[0].content.len(), 1);
        assert!(capped[0].content.iter().all(is_video_part));
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn oversized_video_is_converted_when_a_plugin_is_available() {
        let base = tempfile::tempdir().unwrap();
        install_fake_plugin(
            base.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":true,\"text\":\"a dog on a mat\"}'\n",
        );
        // 14 MiB + 3 bytes of inline video: over the cap, under the plugin's
        // 20 MiB inline limit, so the plugin converts it.
        let big = base64_of_len(MAX_INLINE_VIDEO_BYTES + 3);
        let messages = vec![make_message(
            "m1",
            "user",
            vec![video_part(Some(&big), None)],
        )];
        let capped = cap_oversized_video_parts_with(&messages, None, Some(base.path())).await;
        let texts = text_parts(&capped);
        assert!(
            texts.iter().any(|t| t.contains("[media-assist:video]")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t.contains("a dog on a mat")));
    }
}
