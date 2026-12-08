//! Lazy `file://` media hydration and recent-media retention for the Rust LLM path (#3316).
//!
//! Tool results externalize inline image/audio bytes under
//! `<workspace>/.libragent/tool-results/media/` with `data: None` and
//! `uri: Some("file:///...")` so SQLite and IPC stay lean. Before `convert::chat_request`
//! builds the outbound provider payload, this module:
//! - retains live media only on the most recent `max_recent_media_messages` messages
//!   that carry media (summarizing older media items as compact text), and
//! - reads workspace-scoped `file://` URIs back into base64 `data` while keeping `uri`
//!   intact for `media_assist_fallback`.

use super::media_assist_fallback::{is_multimodal_part, messages_have_multimodal_parts};
use crate::commands::workspace_commands::read_workspace_file_url_as_base64;
use crate::mcp::types::MCPContent;
use crate::models::chat::Message;
use std::collections::HashSet;
use std::path::Path;
use std::slice;

fn has_inline_data(data: &Option<String>) -> bool {
    data.as_ref().is_some_and(|value| !value.trim().is_empty())
}

fn estimate_base64_bytes(data: &str) -> usize {
    (data.len() * 3) / 4
}

fn summarize_historical_media_part(part: &MCPContent, index: usize) -> Option<String> {
    let (kind, mime_type, uri, data) = match part {
        MCPContent::Image {
            data,
            uri,
            mime_type,
        } => ("image", mime_type.as_str(), uri.as_deref(), data.as_deref()),
        MCPContent::Audio {
            data,
            uri,
            mime_type,
        } => ("audio", mime_type.as_str(), uri.as_deref(), data.as_deref()),
        _ => return None,
    };

    let mut payload = serde_json::Map::new();
    payload.insert("kind".to_string(), serde_json::json!(kind));
    if !mime_type.is_empty() {
        payload.insert("mimeType".to_string(), serde_json::json!(mime_type));
    }
    if let Some(uri) = uri.filter(|u| !u.trim().is_empty()) {
        payload.insert("uri".to_string(), serde_json::json!(uri));
    }
    if let Some(raw) = data.filter(|d| !d.trim().is_empty()) {
        payload.insert(
            "embeddedBytes".to_string(),
            serde_json::json!(estimate_base64_bytes(raw)),
        );
    }
    payload.insert(
        "note".to_string(),
        serde_json::json!(
            "Historical media item. Do not call attachments tools or workspace__readFile for it."
        ),
    );

    let json = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string());
    Some(format!(
        "<historical_media_{index}>\n{json}\n</historical_media_{index}>"
    ))
}

/// Returns the payload of a `data:` URI only when its header carries the
/// `;base64` parameter (case-insensitive, RFC 2397). Plain-text `data:` URIs
/// such as `data:image/svg+xml,<svg/>` must not be treated as base64.
fn extract_data_uri_base64(uri: &str) -> Option<String> {
    let (header, base64) = uri.split_once(',')?;
    if !header.to_ascii_lowercase().contains(";base64") {
        return None;
    }
    let trimmed = base64.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

async fn hydrate_media_part(
    part: &MCPContent,
    workspace_dir: Option<&Path>,
    session_id: &str,
) -> MCPContent {
    let (is_image, data, uri, mime_type) = match part {
        MCPContent::Image {
            data,
            uri,
            mime_type,
        } => (true, data, uri, mime_type),
        MCPContent::Audio {
            data,
            uri,
            mime_type,
        } => (false, data, uri, mime_type),
        other => return other.clone(),
    };

    if has_inline_data(data) {
        return part.clone();
    }

    let Some(raw_uri) = uri.as_deref().map(str::trim).filter(|u| !u.is_empty()) else {
        return part.clone();
    };

    let resolved = if raw_uri.starts_with("data:") {
        extract_data_uri_base64(raw_uri)
    } else if raw_uri.starts_with("file://") {
        match workspace_dir {
            Some(dir) => match read_workspace_file_url_as_base64(dir, raw_uri).await {
                Ok(base64) => Some(base64),
                Err(error) => {
                    log::warn!(
                        "Rust LLM executor: failed to hydrate media URI '{}' for session {}: {}",
                        raw_uri,
                        session_id,
                        error
                    );
                    None
                }
            },
            None => {
                log::warn!(
                    "Rust LLM executor: cannot hydrate media URI '{}' for session {} because workspace directory is unavailable",
                    raw_uri,
                    session_id
                );
                None
            }
        }
    } else {
        None
    };

    match resolved {
        Some(base64) => {
            if is_image {
                MCPContent::Image {
                    data: Some(base64),
                    uri: uri.clone(),
                    mime_type: mime_type.clone(),
                }
            } else {
                MCPContent::Audio {
                    data: Some(base64),
                    uri: uri.clone(),
                    mime_type: mime_type.clone(),
                }
            }
        }
        None => part.clone(),
    }
}

/// Hydrate workspace-scoped `file://` media URIs to base64 and summarize older
/// media messages beyond `max_recent_media_messages`.
pub(super) async fn hydrate_messages_media_with_workspace(
    messages: &[Message],
    workspace_dir: Option<&Path>,
    session_id: &str,
    max_recent_media_messages: usize,
) -> Vec<Message> {
    let media_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter_map(|(idx, message)| {
            messages_have_multimodal_parts(slice::from_ref(message)).then_some(idx)
        })
        .collect();

    if media_indices.is_empty() {
        return messages.to_vec();
    }

    let keep_count = max_recent_media_messages.max(1);
    let retained_start = media_indices.len().saturating_sub(keep_count);
    let retained_indices: HashSet<usize> =
        media_indices[retained_start..].iter().copied().collect();

    let mut result = Vec::with_capacity(messages.len());
    for (idx, message) in messages.iter().enumerate() {
        if !messages_have_multimodal_parts(slice::from_ref(message)) {
            result.push(message.clone());
            continue;
        }

        let mut next = message.clone();
        if retained_indices.contains(&idx) {
            let mut hydrated = Vec::with_capacity(message.content.len());
            for part in &message.content {
                hydrated.push(hydrate_media_part(part, workspace_dir, session_id).await);
            }
            next.content = hydrated;
        } else {
            let mut summarized = Vec::with_capacity(message.content.len());
            let mut media_num = 0usize;
            for part in &message.content {
                if is_multimodal_part(part) {
                    media_num += 1;
                    if let Some(summary) = summarize_historical_media_part(part, media_num) {
                        summarized.push(MCPContent::Text { text: summary });
                    }
                } else {
                    summarized.push(part.clone());
                }
            }
            next.content = summarized;
        }
        result.push(next);
    }

    result
}

/// Resolve the session workspace directory and hydrate outbound media messages.
pub(super) async fn hydrate_messages_media(
    messages: &[Message],
    session_id: &str,
    max_recent_media_messages: usize,
) -> Vec<Message> {
    if !messages_have_multimodal_parts(messages) {
        return messages.to_vec();
    }

    let workspace_dir = match crate::session::get_session_manager() {
        Ok(session_manager) => {
            match crate::session::resolve_session_workspace_dir(session_manager, session_id).await {
                Ok(dir) => Some(dir),
                Err(error) => {
                    log::warn!(
                        "Rust LLM executor: cannot resolve workspace directory for session {}: {}",
                        session_id,
                        error
                    );
                    None
                }
            }
        }
        Err(error) => {
            log::warn!(
                "Rust LLM executor: session manager unavailable for session {}: {}",
                session_id,
                error
            );
            None
        }
    };

    hydrate_messages_media_with_workspace(
        messages,
        workspace_dir.as_deref(),
        session_id,
        max_recent_media_messages,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::llm::rust_executor::convert::{self, GenerationOptions};
    use base64::{engine::general_purpose, Engine as _};
    use llm_client::ContentPart;
    use url::Url;

    fn make_message(id: &str, role: &str, content: Vec<MCPContent>) -> Message {
        Message {
            id: id.to_string(),
            session_id: "s1".to_string(),
            role: role.to_string(),
            content,
            tool_calls: None,
            tool_call_id: (role == "tool").then(|| format!("call-{id}")),
            is_streaming: None,
            thinking: None,
            thinking_signature: None,
            assistant_id: None,
            attachments: None,
            tool_use: None,
            usage: None,
            prompt_tokens: None,
            created_at: 0,
            updated_at: 0,
            source: None,
            error: None,
            metadata: None,
        }
    }

    #[tokio::test]
    async fn hydrates_workspace_file_image_and_audio_for_llm_request() {
        let workspace = tempfile::tempdir().unwrap();
        let media_dir = workspace.path().join(".libragent/tool-results/media");
        std::fs::create_dir_all(&media_dir).unwrap();

        let img_bytes = b"\x89PNG\r\n\x1a\nfake-png-bytes";
        let audio_bytes = b"RIFFfake-wav-bytes";
        let img_path = media_dir.join("shot.png");
        let audio_path = media_dir.join("clip.wav");
        std::fs::write(&img_path, img_bytes).unwrap();
        std::fs::write(&audio_path, audio_bytes).unwrap();

        let img_uri = Url::from_file_path(&img_path).unwrap().to_string();
        let audio_uri = Url::from_file_path(&audio_path).unwrap().to_string();

        let messages = vec![make_message(
            "t1",
            "tool",
            vec![
                MCPContent::Text {
                    text: "Screenshot captured".to_string(),
                },
                MCPContent::Image {
                    data: None,
                    uri: Some(img_uri.clone()),
                    mime_type: "image/png".to_string(),
                },
                MCPContent::Audio {
                    data: None,
                    uri: Some(audio_uri.clone()),
                    mime_type: "audio/wav".to_string(),
                },
            ],
        )];

        let hydrated =
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1", 1).await;

        assert_eq!(hydrated.len(), 1);
        match &hydrated[0].content[1] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(
                    data.as_deref(),
                    Some(general_purpose::STANDARD.encode(img_bytes).as_str())
                );
                assert_eq!(uri.as_deref(), Some(img_uri.as_str()));
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected hydrated Image, got {other:?}"),
        }
        match &hydrated[0].content[2] {
            MCPContent::Audio {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(
                    data.as_deref(),
                    Some(general_purpose::STANDARD.encode(audio_bytes).as_str())
                );
                assert_eq!(uri.as_deref(), Some(audio_uri.as_str()));
                assert_eq!(mime_type, "audio/wav");
            }
            other => panic!("expected hydrated Audio, got {other:?}"),
        }

        let request = convert::chat_request(
            "gpt-4o",
            None,
            &hydrated,
            &[],
            None,
            GenerationOptions::default(),
        );
        assert_eq!(
            request.messages[0].content[1],
            ContentPart::Image {
                data: Some(general_purpose::STANDARD.encode(img_bytes)),
                mime_type: "image/png".to_string(),
            }
        );
        assert_eq!(
            request.messages[0].content[2],
            ContentPart::Audio {
                data: Some(general_purpose::STANDARD.encode(audio_bytes)),
                mime_type: "audio/wav".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn rejects_file_uri_outside_workspace_and_omits_gracefully() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let outside_file = outside.path().join("secret.png");
        std::fs::write(&outside_file, b"outside-bytes").unwrap();
        let outside_uri = Url::from_file_path(&outside_file).unwrap().to_string();

        let messages = vec![make_message(
            "t1",
            "tool",
            vec![MCPContent::Image {
                data: None,
                uri: Some(outside_uri.clone()),
                mime_type: "image/png".to_string(),
            }],
        )];

        let hydrated =
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1", 1).await;

        match &hydrated[0].content[0] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert!(data.is_none());
                assert_eq!(uri.as_deref(), Some(outside_uri.as_str()));
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected unhydrated Image, got {other:?}"),
        }

        let request = convert::chat_request(
            "gpt-4o",
            None,
            &hydrated,
            &[],
            None,
            GenerationOptions::default(),
        );
        assert_eq!(
            request.messages[0].content[0],
            ContentPart::Text(format!(
                "[unresolved image omitted from multimodal request: {outside_uri}]"
            ))
        );
    }

    #[tokio::test]
    async fn retains_only_most_recent_media_messages_and_summarizes_older_ones() {
        let workspace = tempfile::tempdir().unwrap();
        let media_dir = workspace.path().join(".libragent/tool-results/media");
        std::fs::create_dir_all(&media_dir).unwrap();

        let older_path = media_dir.join("older.png");
        let newer_path = media_dir.join("newer.png");
        std::fs::write(&older_path, b"older-png").unwrap();
        std::fs::write(&newer_path, b"newer-png").unwrap();

        let older_uri = Url::from_file_path(&older_path).unwrap().to_string();
        let newer_uri = Url::from_file_path(&newer_path).unwrap().to_string();

        let messages = vec![
            make_message(
                "t1",
                "tool",
                vec![
                    MCPContent::Text {
                        text: "first shot".to_string(),
                    },
                    MCPContent::Image {
                        data: None,
                        uri: Some(older_uri.clone()),
                        mime_type: "image/png".to_string(),
                    },
                ],
            ),
            make_message(
                "u1",
                "user",
                vec![MCPContent::Text {
                    text: "take another".to_string(),
                }],
            ),
            make_message(
                "t2",
                "tool",
                vec![MCPContent::Image {
                    data: None,
                    uri: Some(newer_uri.clone()),
                    mime_type: "image/png".to_string(),
                }],
            ),
        ];

        let hydrated =
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1", 1).await;

        match &hydrated[0].content[0] {
            MCPContent::Text { text } => assert_eq!(text, "first shot"),
            other => panic!("expected text preserved, got {other:?}"),
        }
        match &hydrated[0].content[1] {
            MCPContent::Text { text } => {
                assert!(text.contains("<historical_media_1>"));
                assert!(text.contains(&older_uri));
            }
            other => panic!("expected older media to be summarized, got {other:?}"),
        }

        match &hydrated[2].content[0] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(
                    data.as_deref(),
                    Some(general_purpose::STANDARD.encode(b"newer-png").as_str())
                );
                assert_eq!(uri.as_deref(), Some(newer_uri.as_str()));
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected newer media hydrated, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn preserves_already_inlined_user_pasted_images() {
        let messages = vec![make_message(
            "u1",
            "user",
            vec![MCPContent::Image {
                data: Some("iVBORw0KGgo=".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            }],
        )];

        let hydrated = hydrate_messages_media_with_workspace(&messages, None, "s1", 1).await;
        match &hydrated[0].content[0] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(data.as_deref(), Some("iVBORw0KGgo="));
                assert!(uri.is_none());
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected inlined Image preserved, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn externalize_then_hydrate_roundtrip_restores_tool_image_for_llm() {
        let session_id = format!("test-media-roundtrip-{}", uuid::Uuid::new_v4());
        let raw_png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let externalized = crate::agent::tools::externalize_media_content_for_storage(
            &session_id,
            vec![
                MCPContent::Text {
                    text: "Screenshot captured.".to_string(),
                },
                MCPContent::Image {
                    data: Some(raw_png_b64.to_string()),
                    uri: None,
                    mime_type: "image/png".to_string(),
                },
            ],
        )
        .await
        .expect("externalize_media_content_for_storage should persist tool image");

        match &externalized[1] {
            MCPContent::Image { data, uri, .. } => {
                assert!(data.is_none());
                assert!(uri.as_deref().is_some_and(|u| u.starts_with("file://")));
            }
            other => panic!("expected externalized Image, got {other:?}"),
        }

        let messages = vec![make_message("t1", "tool", externalized)];
        let hydrated = hydrate_messages_media(&messages, &session_id, 1).await;
        let request = convert::chat_request(
            "gpt-4o",
            None,
            &hydrated,
            &[],
            None,
            GenerationOptions::default(),
        );

        assert_eq!(
            request.messages[0].content[1],
            ContentPart::Image {
                data: Some(raw_png_b64.to_string()),
                mime_type: "image/png".to_string(),
            }
        );

        if let Ok(manager) = crate::session::get_session_manager() {
            let _ = std::fs::remove_dir_all(manager.get_session_workspace_dir_by_id(&session_id));
        }
    }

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

    #[tokio::test]
    async fn hydrates_base64_data_uri_and_leaves_plain_data_uri_unresolved() {
        let png_uri = "data:image/png;base64,aGVsbG8=";
        let svg_uri = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>";
        let messages = vec![make_message(
            "t1",
            "tool",
            vec![
                MCPContent::Image {
                    data: None,
                    uri: Some(png_uri.to_string()),
                    mime_type: "image/png".to_string(),
                },
                MCPContent::Image {
                    data: None,
                    uri: Some(svg_uri.to_string()),
                    mime_type: "image/svg+xml".to_string(),
                },
            ],
        )];

        let hydrated = hydrate_messages_media_with_workspace(&messages, None, "s1", 1).await;

        match &hydrated[0].content[0] {
            MCPContent::Image { data, uri, .. } => {
                assert_eq!(data.as_deref(), Some("aGVsbG8="));
                assert_eq!(uri.as_deref(), Some(png_uri));
            }
            other => panic!("expected hydrated Image, got {other:?}"),
        }
        match &hydrated[0].content[1] {
            MCPContent::Image { data, uri, .. } => {
                assert!(
                    data.is_none(),
                    "plain data: URI must not be treated as base64"
                );
                assert_eq!(uri.as_deref(), Some(svg_uri));
            }
            other => panic!("expected unhydrated Image, got {other:?}"),
        }
    }
}
