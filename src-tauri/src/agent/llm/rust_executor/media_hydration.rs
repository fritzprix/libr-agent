//! Lazy `file://` media hydration for the Rust LLM path (#3316).
//!
//! Tool results externalize inline image/audio bytes under
//! `<workspace>/.libragent/tool-results/media/` with `data: None` and
//! `uri: Some("file:///...")` so SQLite and IPC stay lean. Before `convert::chat_request`
//! builds the outbound provider payload, this module reads workspace-scoped
//! `file://` URIs back into base64 `data` while keeping `uri` intact for
//! `media_assist_fallback`.
//!
//! Hydration is append-only (#3500): every media message is hydrated on every
//! turn and historical media is never rewritten into text summaries. Stored
//! media is immutable (content-addressed or UUID-named under
//! `.libragent/tool-results/media/`), so the outbound prefix stays
//! byte-identical across turns and the provider prompt cache survives. Media
//! leaves the prompt only when compaction rebuilds the prefix (summary +
//! retained tail) — the single intentional cache-invalidation point.

use super::media_assist_fallback::messages_have_multimodal_parts;
use crate::commands::workspace_commands::read_workspace_file_url_as_base64;
use crate::mcp::types::MCPContent;
use crate::models::chat::Message;
use std::path::Path;
use std::slice;

/// Maximum number of media (image/audio) parts one outbound LLM request keeps
/// live between compactions (#3500).
///
/// Token preflight counts every media part as a fixed ~1000-token placeholder,
/// so token fit alone cannot bound media-heavy histories: hosted providers also
/// reject requests by image count or payload size, and those rejections are not
/// context overflows with an automatic recovery path (a 413 or "too many
/// images" 400 does not match the media-assist fallback). The budget is
/// therefore enforced on every outbound send: under the compaction strategy an
/// over-budget selection first runs best-effort compaction
/// (`completion::request::orchestration::token_limit`), and if compaction
/// cannot reduce the media the request is sent with the media capped to this
/// budget. Non-compaction (sliding-window) strategies cap directly. Between
/// compactions hydration stays append-only, so the prompt-cache prefix is only
/// rebuilt at compaction boundaries — except in the over-budget state itself,
/// where the capped send slides (the alternative is provider rejection).
/// The count is a proxy for payload bytes.
pub(crate) const MAX_LIVE_MEDIA_ITEMS: usize = 16;

/// Placeholder text replacing retired media parts in capped requests. The
/// model still sees a text trace; the media bytes leave the prompt.
const MEDIA_CAP_PLACEHOLDER: &str =
    "[Historical media omitted: only the most recent media items are kept in this request]";

fn is_media_part(part: &MCPContent) -> bool {
    matches!(part, MCPContent::Image { .. } | MCPContent::Audio { .. })
}

/// Counts media (image/audio) parts across all messages, lazy (`data: None`,
/// `uri: Some`) or hydrated alike — preflight sees the pre-hydration form.
pub(crate) fn count_media_items(messages: &[Message]) -> usize {
    messages
        .iter()
        .flat_map(|message| message.content.iter())
        .filter(|part| is_media_part(part))
        .count()
}

/// Caps media to the most recent [`MAX_LIVE_MEDIA_ITEMS`] items (#3500).
///
/// Media parts beyond the budget are replaced with [`MEDIA_CAP_PLACEHOLDER`];
/// the newest items stay live because they are the most relevant. Used for the
/// throwaway compaction-summary request (the summarizer works from text; older
/// media adds cost and rejection risk without signal) and for the bounded-send
/// guarantee when compaction cannot reduce media. Stored messages are
/// untouched, so normal-turn hydration stays append-only and the provider
/// prompt cache is unaffected outside the over-budget state.
pub(crate) fn cap_media_items_to_budget(messages: &[Message]) -> Vec<Message> {
    let total = count_media_items(messages);
    if total <= MAX_LIVE_MEDIA_ITEMS {
        return messages.to_vec();
    }
    let retire_before = total - MAX_LIVE_MEDIA_ITEMS;
    let mut seen = 0usize;
    let mut result = Vec::with_capacity(messages.len());
    for message in messages {
        if !message.content.iter().any(is_media_part) {
            result.push(message.clone());
            continue;
        }
        let mut next = message.clone();
        let mut replaced = false;
        let mut capped = Vec::with_capacity(message.content.len());
        for part in &message.content {
            if seen < retire_before && is_media_part(part) {
                seen += 1;
                replaced = true;
                capped.push(MCPContent::Text {
                    text: MEDIA_CAP_PLACEHOLDER.to_string(),
                });
            } else {
                capped.push(part.clone());
            }
        }
        if replaced {
            next.content = capped;
        }
        result.push(next);
    }
    result
}

fn has_inline_data(data: &Option<String>) -> bool {
    data.as_ref().is_some_and(|value| !value.trim().is_empty())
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

/// Hydrate workspace-scoped `file://` media URIs to base64 for the outbound
/// request. Append-only (#3500): every media message is hydrated and historical
/// media is never summarized, so the provider prompt-cache prefix stays stable
/// between compactions.
pub(super) async fn hydrate_messages_media_with_workspace(
    messages: &[Message],
    workspace_dir: Option<&Path>,
    session_id: &str,
) -> Vec<Message> {
    if !messages_have_multimodal_parts(messages) {
        return messages.to_vec();
    }

    let mut result = Vec::with_capacity(messages.len());
    for message in messages {
        if !messages_have_multimodal_parts(slice::from_ref(message)) {
            result.push(message.clone());
            continue;
        }

        let mut next = message.clone();
        let mut hydrated = Vec::with_capacity(message.content.len());
        for part in &message.content {
            hydrated.push(hydrate_media_part(part, workspace_dir, session_id).await);
        }
        next.content = hydrated;
        result.push(next);
    }

    result
}

/// Resolve the session workspace directory and hydrate outbound media messages.
pub(super) async fn hydrate_messages_media(messages: &[Message], session_id: &str) -> Vec<Message> {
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

    hydrate_messages_media_with_workspace(messages, workspace_dir.as_deref(), session_id).await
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
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1").await;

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
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1").await;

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
    async fn hydrates_every_media_message_and_never_summarizes_older_ones() {
        // #3500: append-only hydration. The older image must stay a live,
        // hydrated image — never a `<historical_media_N>` text rewrite — so a
        // newly arriving image does not mutate the prompt prefix and break the
        // provider's prompt cache.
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
            hydrate_messages_media_with_workspace(&messages, Some(workspace.path()), "s1").await;

        match &hydrated[0].content[0] {
            MCPContent::Text { text } => assert_eq!(text, "first shot"),
            other => panic!("expected text preserved, got {other:?}"),
        }
        match &hydrated[0].content[1] {
            MCPContent::Image {
                data,
                uri,
                mime_type,
            } => {
                assert_eq!(
                    data.as_deref(),
                    Some(general_purpose::STANDARD.encode(b"older-png").as_str())
                );
                assert_eq!(uri.as_deref(), Some(older_uri.as_str()));
                assert_eq!(mime_type, "image/png");
            }
            other => panic!("expected older media hydrated live, got {other:?}"),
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

        let hydrated = hydrate_messages_media_with_workspace(&messages, None, "s1").await;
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
        let hydrated = hydrate_messages_media(&messages, &session_id).await;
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

        let hydrated = hydrate_messages_media_with_workspace(&messages, None, "s1").await;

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

    fn image_part(n: usize) -> MCPContent {
        MCPContent::Image {
            data: Some(general_purpose::STANDARD.encode(format!("img-{n}"))),
            uri: None,
            mime_type: "image/png".to_string(),
        }
    }

    fn audio_part(n: usize) -> MCPContent {
        MCPContent::Audio {
            data: None,
            uri: Some(format!(
                "file:///ws/.libragent/tool-results/media/clip-{n}.wav"
            )),
            mime_type: "audio/wav".to_string(),
        }
    }

    #[test]
    fn count_media_items_counts_image_and_audio_parts_only() {
        // Preflight counts the lazy (data: None, uri: Some) form too.
        let messages = vec![
            make_message(
                "m1",
                "tool",
                vec![
                    MCPContent::Text {
                        text: "shot".to_string(),
                    },
                    image_part(1),
                    image_part(2),
                ],
            ),
            make_message("m2", "user", vec![audio_part(1)]),
            make_message(
                "m3",
                "assistant",
                vec![MCPContent::Text {
                    text: "hi".to_string(),
                }],
            ),
        ];
        assert_eq!(count_media_items(&messages), 3);
        assert_eq!(count_media_items(&[]), 0);
    }

    #[test]
    fn cap_media_items_to_budget_is_noop_at_or_below_budget() {
        let messages = vec![make_message(
            "m1",
            "tool",
            (0..MAX_LIVE_MEDIA_ITEMS).map(image_part).collect(),
        )];
        let capped = cap_media_items_to_budget(&messages);
        assert_eq!(count_media_items(&capped), MAX_LIVE_MEDIA_ITEMS);
        assert_eq!(capped[0].content.len(), messages[0].content.len());
        assert!(capped[0]
            .content
            .iter()
            .all(|part| matches!(part, MCPContent::Image { .. })));
    }

    #[test]
    fn cap_media_items_to_budget_retires_oldest_beyond_budget() {
        let total = MAX_LIVE_MEDIA_ITEMS + 4;
        let messages: Vec<Message> = (0..4)
            .map(|m| {
                make_message(
                    &format!("m{m}"),
                    "tool",
                    (0..5).map(|i| image_part(m * 5 + i)).collect(),
                )
            })
            .collect();
        assert_eq!(count_media_items(&messages), total);

        let capped = cap_media_items_to_budget(&messages);

        // Budget holds; the 4 oldest media parts became placeholders.
        assert_eq!(count_media_items(&capped), MAX_LIVE_MEDIA_ITEMS);
        let placeholders = capped
            .iter()
            .flat_map(|m| m.content.iter())
            .filter(|part| {
                matches!(
                    part,
                    MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
                )
            })
            .count();
        assert_eq!(placeholders, total - MAX_LIVE_MEDIA_ITEMS);

        // Placeholders replace parts in place; message order and ids survive.
        assert_eq!(
            capped.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["m0", "m1", "m2", "m3"]
        );
        assert!(matches!(
            &capped[0].content[0],
            MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
        ));
        assert!(matches!(&capped[0].content[4], MCPContent::Image { .. }));
        // The newest media (last message) stays live.
        assert!(matches!(&capped[3].content[4], MCPContent::Image { .. }));
    }

    #[test]
    fn cap_media_items_to_budget_keeps_newest_media_and_text() {
        // 18 media items: 17 lone tool-message images plus one in the final
        // user message; only the 2 oldest may be retired.
        let mut messages: Vec<Message> = (0..17)
            .map(|i| make_message(&format!("m{i}"), "tool", vec![image_part(i)]))
            .collect();
        messages.push(make_message(
            "last",
            "user",
            vec![
                MCPContent::Text {
                    text: "final question".to_string(),
                },
                image_part(17),
            ],
        ));

        let capped = cap_media_items_to_budget(&messages);

        assert_eq!(count_media_items(&capped), MAX_LIVE_MEDIA_ITEMS);
        assert!(matches!(
            &capped[0].content[0],
            MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
        ));
        assert!(matches!(
            &capped[1].content[0],
            MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
        ));
        // The final request message is untouched.
        assert!(matches!(
            &capped[17].content[0],
            MCPContent::Text { text } if text == "final question"
        ));
        assert!(matches!(&capped[17].content[1], MCPContent::Image { .. }));
    }

    #[test]
    fn cap_media_items_to_budget_passes_sub_budget_payload_through() {
        let messages = vec![
            make_message(
                "t0",
                "user",
                vec![MCPContent::Text {
                    text: "look".to_string(),
                }],
            ),
            make_message(
                "m1",
                "tool",
                vec![
                    MCPContent::Text {
                        text: "shot".to_string(),
                    },
                    image_part(1),
                ],
            ),
        ];
        let capped = cap_media_items_to_budget(&messages);
        assert_eq!(count_media_items(&capped), 1);
        assert!(matches!(
            &capped[1].content[0],
            MCPContent::Text { text } if text == "shot"
        ));
        assert!(matches!(&capped[1].content[1], MCPContent::Image { .. }));
    }
}
