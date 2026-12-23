//! Media budget: counting and capping outbound media parts (#3500).

use crate::mcp::types::MCPContent;
use crate::models::chat::Message;

/// Maximum number of media (image/audio/video) parts one outbound LLM
/// request keeps live between compactions (#3500, video since #3758).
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
    matches!(
        part,
        MCPContent::Image { .. } | MCPContent::Audio { .. } | MCPContent::Video { .. }
    )
}

/// Counts media (image/audio/video) parts across all messages, lazy
/// (`data: None`, `uri: Some`) or hydrated alike — preflight sees the
/// pre-hydration form.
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

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose, Engine as _};

    use crate::agent::llm::rust_executor::media_hydration::test_support::make_message;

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

    fn video_part(n: usize) -> MCPContent {
        MCPContent::Video {
            data: None,
            uri: Some(format!(
                "file:///ws/.libragent/tool-results/media/clip-{n}.mp4"
            )),
            mime_type: "video/mp4".to_string(),
        }
    }

    #[test]
    fn count_media_items_counts_image_audio_and_video_parts() {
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
            make_message("m3", "user", vec![video_part(1)]),
            make_message(
                "m4",
                "assistant",
                vec![MCPContent::Text {
                    text: "hi".to_string(),
                }],
            ),
        ];
        assert_eq!(count_media_items(&messages), 4);
        assert_eq!(count_media_items(&[]), 0);
    }

    #[test]
    fn cap_media_items_to_budget_retires_video_parts_too() {
        // #3758: video counts toward the budget like image and audio.
        let total = MAX_LIVE_MEDIA_ITEMS + 2;
        let messages: Vec<Message> = (0..total)
            .map(|i| make_message(&format!("m{i}"), "tool", vec![video_part(i)]))
            .collect();
        assert_eq!(count_media_items(&messages), total);

        let capped = cap_media_items_to_budget(&messages);

        assert_eq!(count_media_items(&capped), MAX_LIVE_MEDIA_ITEMS);
        // The two oldest videos became placeholders; the rest stay live.
        assert!(matches!(
            &capped[0].content[0],
            MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
        ));
        assert!(matches!(
            &capped[1].content[0],
            MCPContent::Text { text } if text == MEDIA_CAP_PLACEHOLDER
        ));
        assert!(matches!(&capped[2].content[0], MCPContent::Video { .. }));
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
