//! MediaAssist fallback for multimodal capability rejection on the Rust LLM path (#3090).
//!
//! - Detects multimodal capability rejections (400 / 415 / 422 with multimodal hint,
//!   or 5xx with explicit capability-reject hint). Never triggers on context-limit,
//!   429, or opaque 5xx.
//! - Prefers the host MediaAssist plugin (`media_assist::run_plugin`) unless the
//!   session is Docker/Harbor-isolated; otherwise strips media and appends the
//!   `@skill:libragent-plugin` placeholder.
//! - Remembers the last `(provider, model)` route that required fallback in process
//!   memory so subsequent turns pre-convert/strip outbound payloads.

use crate::mcp::builtin::workspace::utils::is_session_docker_isolated;
use crate::mcp::types::MCPContent;
use crate::media_assist::{self, RunRequest};
use crate::models::chat::Message;
use crate::session::get_session_manager;
use llm_client::{ErrorKind, LlmError};
use regex::Regex;
use std::path::Path;
use std::sync::{LazyLock, Mutex};

pub const MEDIA_ASSIST_SKILL_NAME: &str = "libragent-plugin";

static MULTIMODAL_ERROR_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(audio|image|video|modality|modalities|input_audio|multimodal|unsupported\s+(?:media|content|modality)|invalid.*(?:image|audio|video)|does not support\s+(?:audio|image|video|media|modalit\w*))\b",
    )
    .expect("valid multimodal error regex")
});

static MULTIMODAL_CAPABILITY_REJECT_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:audio|image|video|input_audio)\s+input\s+is\s+not\s+supported\b|\bdoes\s+not\s+support\s+(?:audio|image|video|media|modalit\w*)\b|\bunsupported\s+(?:media|content|modality|audio|image|video)\b|\bmmproj\b|\bmodalit(?:y|ies)\s+(?:are\s+)?(?:not\s+supported|unsupported)\b",
    )
    .expect("valid multimodal capability reject regex")
});

static RATE_LIMIT_HINT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(429|rate\s*limit|quota\s*exceeded)\b").expect("valid rate limit regex")
});

static SERVER_ERROR_STATUS_HINT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b5\d{2}\b").expect("valid 5xx regex"));

static REMOTE_OR_DATA_URI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(https?|data|blob):").expect("valid remote uri regex"));

static REMEMBERED_STRIP_ROUTE_KEY: LazyLock<Mutex<Option<String>>> =
    LazyLock::new(|| Mutex::new(None));

/// Which media modalities were removed from an outbound payload. Video
/// appears here since #3757 added `MCPContent::Video`; #3758 converts or
/// strips it like image and audio.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StrippedModalities {
    pub image: bool,
    pub audio: bool,
    pub video: bool,
}

impl StrippedModalities {
    pub fn any(self) -> bool {
        self.image || self.audio || self.video
    }

    /// Only video was stripped (#3758).
    pub fn video_only() -> Self {
        Self {
            image: false,
            audio: false,
            video: true,
        }
    }
}

pub fn media_assist_capability_route_key(provider: &str, model: &str) -> String {
    format!("{}\0{}", provider.trim(), model.trim())
}

pub fn remember_strip_for_route(provider: &str, model: &str) {
    if let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() {
        *guard = Some(media_assist_capability_route_key(provider, model));
    }
}

/// True when outbound messages for this route should be pre-converted/stripped.
/// Changing provider or model clears the remembered route.
pub fn should_strip_for_route(provider: &str, model: &str) -> bool {
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return false;
    };
    let Some(ref remembered) = *guard else {
        return false;
    };
    let key = media_assist_capability_route_key(provider, model);
    if key != *remembered {
        *guard = None;
        return false;
    }
    true
}

/// Drop the remembered strip route. Also used by the integration tests to
/// isolate each other from the process-wide route memory.
pub fn clear_strip_route_memory() {
    if let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() {
        *guard = None;
    }
}

pub fn is_multimodal_part(part: &MCPContent) -> bool {
    matches!(
        part,
        MCPContent::Image { .. } | MCPContent::Audio { .. } | MCPContent::Video { .. }
    )
}

pub fn messages_have_multimodal_parts(messages: &[Message]) -> bool {
    messages
        .iter()
        .any(|m| m.content.iter().any(is_multimodal_part))
}

pub fn collect_stripped_modalities(content: &[MCPContent]) -> StrippedModalities {
    let mut result = StrippedModalities::default();
    for part in content {
        match part {
            MCPContent::Image { .. } => result.image = true,
            MCPContent::Audio { .. } => result.audio = true,
            MCPContent::Video { .. } => result.video = true,
            _ => {}
        }
    }
    result
}

pub fn build_media_assist_placeholder(stripped: StrippedModalities) -> String {
    let mut kinds = Vec::new();
    if stripped.audio {
        kinds.push("audio");
    }
    if stripped.image {
        kinds.push("image");
    }
    if stripped.video {
        kinds.push("video");
    }
    let kind_list = if kinds.is_empty() {
        "media".to_string()
    } else {
        kinds.join("/")
    };

    [
        format!(
            "[media-assist] Multimodal {kind_list} was stripped because this model/runtime rejected it (capability reject after media content; may arrive as HTTP 400 or mislabeled 5xx)."
        ),
        "Continue the task with external commands or sparse samples if needed (e.g. ffmpeg keyframes, OCR CLI, media__seeContent on a few frames). Do not spend the session apt/pip-installing ASR/OCR stacks.".to_string(),
        format!(
            "For a durable fix on this machine: load @skill:{MEDIA_ASSIST_SKILL_NAME}, implement a MediaAssist plugin (audio|image|video → text), run its verify script, then deploy to the harness plugin path. Once deployed, LibrAgent will auto-convert media on future modality failures."
        ),
    ]
    .join("\n")
}

pub fn strip_multimodal_content(content: &[MCPContent]) -> Vec<MCPContent> {
    let stripped = collect_stripped_modalities(content);
    if !stripped.any() {
        return content.to_vec();
    }
    let mut kept: Vec<MCPContent> = content
        .iter()
        .filter(|part| !is_multimodal_part(part))
        .cloned()
        .collect();
    kept.push(MCPContent::Text {
        text: build_media_assist_placeholder(stripped),
    });
    kept
}

pub fn strip_multimodal_from_messages(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| {
            if !message.content.iter().any(is_multimodal_part) {
                return message.clone();
            }
            let mut next = message.clone();
            next.content = strip_multimodal_content(&message.content);
            next
        })
        .collect()
}

/// Index of the last `assistant` message, if the thread has one.
fn last_assistant_index(messages: &[Message]) -> Option<usize> {
    messages.iter().rposition(|m| m.role == "assistant")
}

/// True when the thread already proved multimodal success (#3858): a
/// multimodal part sits before the last assistant message, so an earlier
/// media-bearing request completed and the route does handle media.
pub fn has_prior_multimodal_success(messages: &[Message]) -> bool {
    let Some(last_assistant) = last_assistant_index(messages) else {
        return false;
    };
    messages[..last_assistant]
        .iter()
        .any(|m| m.content.iter().any(is_multimodal_part))
}

/// True when the latest turn — the messages after the last assistant message —
/// carries multimodal parts (#3858).
pub fn latest_turn_has_multimodal_parts(messages: &[Message]) -> bool {
    let start = last_assistant_index(messages).map(|i| i + 1).unwrap_or(0);
    messages[start..]
        .iter()
        .any(|m| m.content.iter().any(is_multimodal_part))
}

/// True when a rejection can be treated as per-turn instead of route-wide
/// (#3858): the thread proved multimodal success earlier, and the latest turn
/// carries new media that alone may have caused the rejection (a WebP saved
/// as `.jpg`, a corrupt file). Only that turn's media is then redacted and
/// the route memory stays untouched, instead of pre-stripping every later
/// image on the route.
pub fn selective_redaction_applies(messages: &[Message]) -> bool {
    has_prior_multimodal_success(messages) && latest_turn_has_multimodal_parts(messages)
}

/// Placeholder for the latest turn's redacted media (#3858). Unlike the
/// route-wide placeholder it does not claim the model lacks vision — earlier
/// media in the same thread was accepted.
pub fn build_latest_turn_placeholder(stripped: StrippedModalities) -> String {
    let mut kinds = Vec::new();
    if stripped.audio {
        kinds.push("audio");
    }
    if stripped.image {
        kinds.push("image");
    }
    if stripped.video {
        kinds.push("video");
    }
    let kind_list = if kinds.is_empty() {
        "media".to_string()
    } else {
        kinds.join("/")
    };
    format!(
        "[media-assist] The {kind_list} media in the latest turn was removed because the provider rejected this request. Earlier media in this conversation was accepted, so this model does handle media — do not conclude vision is unavailable and do not strip future images. Re-encode or re-send the rejected file (e.g. convert a WebP mislabeled as .jpg, or sample frames with ffmpeg/OCR), then continue the task."
    )
}

/// Redact only the latest turn's multimodal parts (#3858). Messages after the
/// last assistant message lose their media parts and gain a per-turn
/// placeholder; everything up to and including the last assistant message —
/// the provider KV-cache prefix — is preserved untouched.
pub fn redact_latest_turn_media(messages: &[Message]) -> Vec<Message> {
    let start = last_assistant_index(messages).map(|i| i + 1).unwrap_or(0);
    messages
        .iter()
        .enumerate()
        .map(|(idx, message)| {
            if idx < start || !message.content.iter().any(is_multimodal_part) {
                return message.clone();
            }
            let stripped = collect_stripped_modalities(&message.content);
            let mut next = message.clone();
            next.content = message
                .content
                .iter()
                .filter(|part| !is_multimodal_part(part))
                .cloned()
                .chain(std::iter::once(MCPContent::Text {
                    text: build_latest_turn_placeholder(stripped),
                }))
                .collect();
            next
        })
        .collect()
}

pub fn should_attempt_media_assist_fallback(error: &LlmError, messages: &[Message]) -> bool {
    if !messages_have_multimodal_parts(messages) {
        return false;
    }

    let blob = &error.message;
    // A provider context overflow steps the compaction ladder (#3377), not
    // media assist. The typed kind is the signal: the old text regex could
    // not tell a context-limit message that mentions media from a multimodal
    // rejection (#3380).
    if error.kind == ErrorKind::ContextOverflow {
        return false;
    }

    if error.kind == ErrorKind::RateLimit
        || error.status == Some(429)
        || RATE_LIMIT_HINT.is_match(blob)
    {
        return false;
    }

    let is_server_failure =
        error.status.is_some_and(|s| s >= 500) || SERVER_ERROR_STATUS_HINT.is_match(blob);
    if is_server_failure {
        return MULTIMODAL_CAPABILITY_REJECT_HINT.is_match(blob);
    }

    match error.status {
        Some(415) => true,
        Some(400 | 422) => MULTIMODAL_ERROR_HINT.is_match(blob),
        // Stream or transport errors carry no HTTP status but still describe a
        // modality rejection in their message; apply the multimodal hint to any
        // error without an HTTP status.
        None => MULTIMODAL_ERROR_HINT.is_match(blob),
        _ => false,
    }
}

pub fn local_media_path_for_plugin(uri: Option<&str>) -> Option<String> {
    let trimmed = uri?.trim();
    if trimmed.is_empty() || REMOTE_OR_DATA_URI.is_match(trimmed) {
        return None;
    }
    Some(trimmed.to_string())
}

pub(crate) async fn convert_part_with_plugin(
    base_data_dir: &Path,
    part: &MCPContent,
) -> Option<String> {
    let (modality, mime_type, uri, data) = match part {
        MCPContent::Image {
            data,
            uri,
            mime_type,
        } => (
            "image",
            if mime_type.is_empty() {
                "image/png"
            } else {
                mime_type.as_str()
            },
            uri.as_deref(),
            data.as_deref(),
        ),
        MCPContent::Audio {
            data,
            uri,
            mime_type,
        } => (
            "audio",
            if mime_type.is_empty() {
                "audio/wav"
            } else {
                mime_type.as_str()
            },
            uri.as_deref(),
            data.as_deref(),
        ),
        MCPContent::Video {
            data,
            uri,
            mime_type,
        } => (
            "video",
            if mime_type.is_empty() {
                "video/mp4"
            } else {
                mime_type.as_str()
            },
            uri.as_deref(),
            data.as_deref(),
        ),
        _ => return None,
    };

    let path = local_media_path_for_plugin(uri);
    let mut data_base64 = data
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    // A video with a local path goes to the plugin as a path only: inline
    // video bytes routinely exceed the plugin's 20 MiB input cap, while the
    // plugin reads the file itself (#3758).
    if modality == "video" && path.is_some() {
        data_base64 = None;
    }
    if path.is_none() && data_base64.is_none() {
        return None;
    }

    let req = RunRequest {
        modality: modality.to_string(),
        mime_type: mime_type.to_string(),
        path,
        data_base64,
        max_output_chars: None,
    };
    let resp = match media_assist::run_plugin(base_data_dir, req).await {
        Ok(resp) => resp,
        Err(error) => {
            log::warn!("media-assist plugin failed for {modality}: {error}");
            return None;
        }
    };
    if !resp.ok {
        log::warn!(
            "media-assist plugin rejected {modality}: error={} message={}",
            resp.error.as_deref().unwrap_or("unknown"),
            resp.message.as_deref().unwrap_or("no message"),
        );
        return None;
    }
    let text = resp
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(text) = text else {
        log::warn!("media-assist plugin returned ok for {modality} but no text");
        return None;
    };
    let note = resp
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|n| format!(" ({n})"))
        .unwrap_or_default();
    Some(format!("[media-assist:{modality}]{note}\n{text}"))
}

pub async fn prepare_messages_for_media_assist_retry_with_dir(
    messages: &[Message],
    base_data_dir: Option<&Path>,
    docker_isolated: bool,
) -> (Vec<Message>, bool) {
    if docker_isolated {
        return (strip_multimodal_from_messages(messages), false);
    }
    let Some(base_dir) = base_data_dir else {
        return (strip_multimodal_from_messages(messages), false);
    };
    let status = media_assist::load_status(base_dir);
    if !status.installed {
        return (strip_multimodal_from_messages(messages), false);
    }

    let mut used_plugin = false;
    let mut next_messages = Vec::with_capacity(messages.len());

    for message in messages {
        if !message.content.iter().any(is_multimodal_part) {
            next_messages.push(message.clone());
            continue;
        }
        let mut next_content = Vec::with_capacity(message.content.len());
        let mut failed_strip = StrippedModalities::default();

        for part in &message.content {
            if !is_multimodal_part(part) {
                next_content.push(part.clone());
                continue;
            }
            if let Some(converted) = convert_part_with_plugin(base_dir, part).await {
                used_plugin = true;
                next_content.push(MCPContent::Text { text: converted });
            } else {
                match part {
                    MCPContent::Image { .. } => failed_strip.image = true,
                    MCPContent::Audio { .. } => failed_strip.audio = true,
                    MCPContent::Video { .. } => failed_strip.video = true,
                    _ => {}
                }
            }
        }

        if failed_strip.any() {
            next_content.push(MCPContent::Text {
                text: build_media_assist_placeholder(failed_strip),
            });
        }

        let mut next = message.clone();
        next.content = next_content;
        next_messages.push(next);
    }

    (next_messages, used_plugin)
}

/// Prefer host plugin conversion; fall back to strip + skill placeholder.
/// Never runs host plugins for Docker or Harbor sessions.
pub async fn prepare_messages_for_media_assist_retry(
    messages: &[Message],
    session_id: &str,
) -> (Vec<Message>, bool) {
    let docker_isolated =
        !session_id.trim().is_empty() && is_session_docker_isolated(session_id).await;
    let base_dir = get_session_manager()
        .ok()
        .map(|mgr| mgr.get_base_data_dir().clone());
    prepare_messages_for_media_assist_retry_with_dir(messages, base_dir.as_deref(), docker_isolated)
        .await
}

pub(crate) fn is_video_part(part: &MCPContent) -> bool {
    matches!(part, MCPContent::Video { .. })
}

pub(crate) fn messages_have_video_parts(messages: &[Message]) -> bool {
    messages
        .iter()
        .any(|message| message.content.iter().any(is_video_part))
}

/// Placeholder text for an outbound payload whose video parts were stripped
/// or replaced (#3758). Shared with the oversized-video cap
/// (`media_hydration::video_cap`).
pub(crate) fn video_strip_placeholder() -> String {
    build_media_assist_placeholder(StrippedModalities::video_only())
}

/// Base data dir for host-plugin conversion, or `None` when this session may
/// not run host plugins: Docker/Harbor-isolated sessions never do (#3090),
/// and neither does a machine without a session manager (#3758). The
/// installed check stays with the conversion itself, mirroring
/// [`prepare_messages_for_media_assist_retry_with_dir`].
pub(crate) async fn video_plugin_base_dir(session_id: &str) -> Option<std::path::PathBuf> {
    let docker_isolated =
        !session_id.trim().is_empty() && is_session_docker_isolated(session_id).await;
    if docker_isolated {
        return None;
    }
    get_session_manager()
        .ok()
        .map(|mgr| mgr.get_base_data_dir().clone())
}

/// Replace every `video` part with the media-assist placeholder, leaving
/// image and audio parts untouched (#3758).
fn strip_video_parts_from_messages(messages: &[Message]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| {
            if !message.content.iter().any(is_video_part) {
                return message.clone();
            }
            let mut kept: Vec<MCPContent> = Vec::with_capacity(message.content.len());
            for part in &message.content {
                if is_video_part(part) {
                    continue;
                }
                kept.push(part.clone());
            }
            kept.push(MCPContent::Text {
                text: video_strip_placeholder(),
            });
            let mut next = message.clone();
            next.content = kept;
            next
        })
        .collect()
}

/// Convert `video` parts to text before send (#3758). Providers that never
/// reject video — Anthropic serializes it as a text placeholder — would
/// otherwise forward raw video bytes no one converts, and oversized videos
/// bloat the payload past what the provider or the MediaAssist plugin
/// accepts. Image and audio parts stay untouched. A video the plugin cannot
/// convert (no plugin, Docker isolation, or plugin failure) is replaced with
/// the media-assist placeholder text.
pub async fn convert_video_parts_to_text(messages: &[Message], session_id: &str) -> Vec<Message> {
    if !messages_have_video_parts(messages) {
        return messages.to_vec();
    }
    match video_plugin_base_dir(session_id).await {
        Some(base_dir) => convert_video_parts_with_dir(messages, &base_dir).await,
        None => strip_video_parts_from_messages(messages),
    }
}

/// [`convert_video_parts_to_text`] with an explicit plugin base dir, for
/// callers that already resolved it and for tests.
pub(crate) async fn convert_video_parts_with_dir(
    messages: &[Message],
    base_data_dir: &Path,
) -> Vec<Message> {
    if !messages_have_video_parts(messages) {
        return messages.to_vec();
    }
    let status = media_assist::load_status(base_data_dir);
    if !status.installed {
        return strip_video_parts_from_messages(messages);
    }

    let mut next_messages = Vec::with_capacity(messages.len());
    for message in messages {
        if !message.content.iter().any(is_video_part) {
            next_messages.push(message.clone());
            continue;
        }
        let mut next_content = Vec::with_capacity(message.content.len());
        let mut failed_video = false;
        for part in &message.content {
            if !is_video_part(part) {
                next_content.push(part.clone());
                continue;
            }
            match convert_part_with_plugin(base_data_dir, part).await {
                Some(converted) => next_content.push(MCPContent::Text { text: converted }),
                None => failed_video = true,
            }
        }
        if failed_video {
            next_content.push(MCPContent::Text {
                text: video_strip_placeholder(),
            });
        }
        let mut next = message.clone();
        next.content = next_content;
        next_messages.push(next);
    }
    next_messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use llm_client::{ChatProvider, CustomOpenAi, Endpoint};

    /// A provider using every trait default, so `http_error` classifies with
    /// the same rules the client uses (#3380).
    fn default_test_provider() -> CustomOpenAi {
        CustomOpenAi {
            endpoint: Endpoint {
                base_url: "http://127.0.0.1:1".to_string(),
                api_key: None,
            },
        }
    }

    fn msg_with_content(content: Vec<MCPContent>) -> Message {
        Message {
            id: "m1".to_string(),
            session_id: "s1".to_string(),
            role: "user".to_string(),
            content,
            tool_calls: None,
            tool_call_id: None,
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

    fn image_msg() -> Message {
        msg_with_content(vec![
            MCPContent::Text {
                text: "describe".to_string(),
            },
            MCPContent::Image {
                data: Some("AAAA".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
        ])
    }

    fn video_part(uri: Option<&str>, data: Option<&str>) -> MCPContent {
        MCPContent::Video {
            data: data.map(str::to_string),
            uri: uri.map(str::to_string),
            mime_type: "video/mp4".to_string(),
        }
    }

    /// Fake plugin that echoes the `modality` and `path` fields of its stdin
    /// request, so tests can assert what the runner actually passed.
    #[cfg(unix)]
    const ECHO_REQUEST_PLUGIN: &str = r#"#!/bin/sh
input=$(cat)
modality=$(printf '%s' "$input" | sed -n 's/.*"modality":"\([^"]*\)".*/\1/p')
path=$(printf '%s' "$input" | sed -n 's/.*"path":"\([^"]*\)".*/\1/p')
printf '{"ok":true,"text":"modality=%s path=%s"}\n' "$modality" "$path"
"#;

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

    /// Install a runnable fake plugin under `{base}/harness-plugins/media-assist/v1`
    /// so `media_assist::load_status` reports it installed and `run_plugin`
    /// actually spawns it.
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

    #[test]
    fn fallback_decision_matches_multimodal_rejects_and_ignores_others() {
        let msgs = vec![image_msg()];
        let text_only = vec![msg_with_content(vec![MCPContent::Text {
            text: "hi".to_string(),
        }])];

        // 400 with multimodal hint -> true
        assert!(should_attempt_media_assist_fallback(
            &LlmError::from_http_status(400, "model does not support image input"),
            &msgs
        ));
        // 415 -> always true when media present
        assert!(should_attempt_media_assist_fallback(
            &LlmError::from_http_status(415, "unsupported media type"),
            &msgs
        ));
        // 500 with explicit capability reject -> true
        assert!(should_attempt_media_assist_fallback(
            &LlmError::from_http_status(500, "audio input is not supported; missing mmproj"),
            &msgs
        ));
        // Opaque 500 -> false
        assert!(!should_attempt_media_assist_fallback(
            &LlmError::from_http_status(500, "internal server error while processing image"),
            &msgs
        ));
        // 429 rate limit -> false
        assert!(!should_attempt_media_assist_fallback(
            &LlmError::from_http_status(429, "rate limit exceeded for image"),
            &msgs
        ));
        // Context limit -> false, by the typed kind the default `http_error`
        // sets (#3380): this message mentions "image", which the old text
        // regex could not tell from a multimodal rejection.
        let overflow =
            default_test_provider().http_error(400, "maximum context length exceeded with image");
        assert_eq!(overflow.kind, ErrorKind::ContextOverflow);
        assert!(!should_attempt_media_assist_fallback(&overflow, &msgs));
        // No multimodal parts -> false
        assert!(!should_attempt_media_assist_fallback(
            &LlmError::from_http_status(400, "model does not support image input"),
            &text_only
        ));
    }

    #[tokio::test]
    async fn route_memory_persists_for_same_route_and_clears_on_change() {
        // The route memory is process-wide; hold the global test lock so
        // tests that assert on it (#3858 completion.rs) do not race.
        let _lock = crate::state::lock_test_global_state().await;
        clear_strip_route_memory();
        assert!(!should_strip_for_route("openai", "gpt-4o-mini"));

        remember_strip_for_route("openai", "gpt-4o-mini");
        assert!(should_strip_for_route("openai", "gpt-4o-mini"));
        assert!(!should_strip_for_route("openai", "gpt-4o"));
        // Changing route cleared memory
        assert!(!should_strip_for_route("openai", "gpt-4o-mini"));
    }

    fn assistant_msg(text: &str) -> Message {
        let mut message = msg_with_content(vec![MCPContent::Text {
            text: text.to_string(),
        }]);
        message.role = "assistant".to_string();
        message
    }

    /// #3858: per-turn redaction needs BOTH a proven multimodal success
    /// earlier in the thread and new media in the latest turn.
    #[test]
    fn selective_redaction_requires_prior_success_and_new_latest_media() {
        let prior_image = image_msg();
        let assistant = assistant_msg("done");
        let latest_image = msg_with_content(vec![
            MCPContent::Text {
                text: "describe again".to_string(),
            },
            MCPContent::Image {
                data: Some("BBBB".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
        ]);

        // Prior success + new media in the latest turn -> per-turn redaction.
        assert!(selective_redaction_applies(&[
            prior_image.clone(),
            assistant.clone(),
            latest_image.clone()
        ]));
        // No assistant reply yet -> nothing proved; stay route-wide (#3090).
        assert!(!selective_redaction_applies(&[latest_image.clone()]));
        // Prior success but the latest turn is text-only -> route-wide.
        assert!(!selective_redaction_applies(&[
            prior_image.clone(),
            assistant.clone()
        ]));
        // Media only after the assistant (no prior success) -> route-wide.
        assert!(!selective_redaction_applies(&[
            assistant_msg("hi"),
            latest_image.clone(),
        ]));
    }

    /// #3858: redaction preserves the KV-cache prefix (everything up to and
    /// including the last assistant message) and replaces only the latest
    /// turn's media with the per-turn placeholder.
    #[test]
    fn redact_latest_turn_keeps_earlier_media_and_marks_the_turn() {
        let messages = vec![
            image_msg(),
            assistant_msg("done"),
            msg_with_content(vec![
                MCPContent::Text {
                    text: "describe again".to_string(),
                },
                MCPContent::Image {
                    data: Some("BBBB".to_string()),
                    uri: None,
                    mime_type: "image/png".to_string(),
                },
            ]),
        ];
        let redacted = redact_latest_turn_media(&messages);
        assert_eq!(redacted.len(), 3);

        // Prefix untouched: the earlier image and the assistant reply survive.
        assert!(matches!(redacted[0].content[1], MCPContent::Image { .. }));
        assert_eq!(redacted[1].role, "assistant");

        // Latest turn: media redacted, text kept, per-turn placeholder added.
        assert!(!redacted[2].content.iter().any(is_multimodal_part));
        assert!(text_parts(&redacted[2..])
            .iter()
            .any(|t| t == "describe again"));
        assert!(text_parts(&redacted[2..])
            .iter()
            .any(|t| t.contains("latest turn")));
        // The route-wide placeholder wording is not used here.
        assert!(!text_parts(&redacted[2..])
            .iter()
            .any(|t| t.contains("this model/runtime rejected it")));
    }

    #[test]
    fn strip_replaces_media_with_placeholder_and_keeps_text() {
        let stripped = strip_multimodal_from_messages(&[image_msg()]);
        assert_eq!(stripped.len(), 1);
        assert_eq!(stripped[0].content.len(), 2);
        match &stripped[0].content[1] {
            MCPContent::Text { text } => {
                assert!(text.contains("[media-assist] Multimodal image was stripped"));
                assert!(text.contains("@skill:libragent-plugin"));
            }
            other => panic!("expected placeholder text, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn docker_isolated_session_never_runs_plugin() {
        // An actually installed plugin: if the isolation check were removed,
        // the plugin would run and leave its marker file behind.
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("plugin-ran");
        install_fake_plugin(
            tmp.path(),
            &format!(
                "#!/bin/sh\ncat >/dev/null\ntouch '{}'\necho '{{\"ok\":true,\"text\":\"converted\"}}'\n",
                marker.display()
            ),
        );
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[image_msg()],
            Some(tmp.path()),
            true,
        )
        .await;
        assert!(!used_plugin);
        assert!(
            !marker.exists(),
            "docker-isolated session ran the host plugin"
        );
        assert!(!messages_have_multimodal_parts(&prepared));
        assert!(text_parts(&prepared)
            .iter()
            .any(|t| t.contains("[media-assist]")));
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn installed_plugin_converts_media_parts() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake_plugin(
            tmp.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":true,\"text\":\"a cat on a mat\"}'\n",
        );
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[image_msg()],
            Some(tmp.path()),
            false,
        )
        .await;
        assert!(used_plugin);
        assert!(!messages_have_multimodal_parts(&prepared));
        let text = text_parts(&prepared).join("\n");
        assert!(text.contains("[media-assist:image]"), "text: {text}");
        assert!(text.contains("a cat on a mat"), "text: {text}");
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn failing_plugin_strips_media_with_placeholder() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake_plugin(
            tmp.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":false,\"error\":\"exec_failed\",\"message\":\"no asr\"}'\n",
        );
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[image_msg()],
            Some(tmp.path()),
            false,
        )
        .await;
        assert!(!used_plugin);
        assert!(!messages_have_multimodal_parts(&prepared));
        assert!(text_parts(&prepared)
            .iter()
            .any(|t| t.contains("@skill:libragent-plugin")));
    }

    #[tokio::test]
    async fn missing_plugin_strips_media_with_placeholder() {
        let tmp = tempfile::tempdir().unwrap();
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[image_msg()],
            Some(tmp.path()),
            false,
        )
        .await;
        assert!(!used_plugin);
        assert!(!messages_have_multimodal_parts(&prepared));
        assert!(text_parts(&prepared)
            .iter()
            .any(|t| t.contains("[media-assist]")));
    }

    #[test]
    fn status_less_multimodal_rejection_still_triggers_fallback() {
        // Stream/transport errors carry no HTTP status; multimodal hint still applies.
        let msgs = vec![image_msg()];
        let stream_error = LlmError::new(
            ErrorKind::Service,
            "TEST",
            "stream failed: model does not support image input",
        );
        assert!(should_attempt_media_assist_fallback(&stream_error, &msgs));

        let unrelated = LlmError::new(ErrorKind::Network, "TEST", "connection reset by peer");
        assert!(!should_attempt_media_assist_fallback(&unrelated, &msgs));
    }

    #[test]
    fn collect_stripped_modalities_detects_video() {
        // #3757 added video parts; #3758 strips them like image and audio.
        let stripped = collect_stripped_modalities(&[video_part(None, Some("AAAA"))]);
        assert!(stripped.video);
        assert!(!stripped.image);
        assert!(!stripped.audio);
        assert!(stripped.any());
    }

    #[test]
    fn video_only_message_strips_with_video_placeholder() {
        // Before #3758 a video-only message survived the pre-strip untouched
        // because `collect_stripped_modalities` only knew image and audio.
        let msgs = vec![msg_with_content(vec![
            MCPContent::Text {
                text: "watch".to_string(),
            },
            video_part(None, Some("AAAA")),
        ])];
        let stripped = strip_multimodal_from_messages(&msgs);
        assert_eq!(stripped.len(), 1);
        assert!(!messages_have_multimodal_parts(&stripped));
        let texts = text_parts(&stripped);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Multimodal video was stripped")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|t| t.contains("@skill:libragent-plugin")));
    }

    #[test]
    fn mixed_media_placeholder_names_all_stripped_kinds() {
        let msgs = vec![msg_with_content(vec![
            MCPContent::Image {
                data: Some("AAAA".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
            video_part(None, Some("AAAA")),
        ])];
        let stripped = strip_multimodal_from_messages(&msgs);
        assert!(
            text_parts(&stripped)
                .iter()
                .any(|t| t.contains("Multimodal image/video was stripped")),
            "{:?}",
            text_parts(&stripped)
        );
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn video_part_reaches_plugin_with_modality_and_local_path() {
        let tmp = tempfile::tempdir().unwrap();
        let media = tmp.path().join("clip.mp4");
        std::fs::write(&media, b"fake video bytes").unwrap();
        install_fake_plugin(tmp.path(), ECHO_REQUEST_PLUGIN);
        // Inline data must not ride along when a local path exists: the
        // runner's inline input cap is 20 MiB and videos routinely exceed it.
        let part = video_part(
            Some(&format!("file://{}", media.display())),
            Some("aGVsbG8="),
        );
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[msg_with_content(vec![part])],
            Some(tmp.path()),
            false,
        )
        .await;
        assert!(used_plugin);
        let text = text_parts(&prepared).join("\n");
        assert!(text.contains("[media-assist:video]"), "text: {text}");
        assert!(text.contains("modality=video"), "text: {text}");
        assert!(text.contains(&media.display().to_string()), "text: {text}");
        assert!(
            !text.contains("aGVsbG8="),
            "inline video data leaked to the plugin: {text}"
        );
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn failing_plugin_strips_video_with_placeholder() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake_plugin(
            tmp.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":false,\"error\":\"exec_failed\",\"message\":\"no video support\"}'\n",
        );
        let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
            &[msg_with_content(vec![video_part(None, Some("AAAA"))])],
            Some(tmp.path()),
            false,
        )
        .await;
        assert!(!used_plugin);
        assert!(!messages_have_multimodal_parts(&prepared));
        assert!(
            text_parts(&prepared)
                .iter()
                .any(|t| t.contains("Multimodal video was stripped")),
            "{:?}",
            text_parts(&prepared)
        );
    }

    #[cfg(unix)] // the fake plugin is a POSIX shell script
    #[tokio::test]
    async fn convert_video_parts_converts_video_and_keeps_image_audio() {
        let tmp = tempfile::tempdir().unwrap();
        install_fake_plugin(tmp.path(), ECHO_REQUEST_PLUGIN);
        let messages = vec![msg_with_content(vec![
            MCPContent::Image {
                data: Some("AAAA".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
            MCPContent::Audio {
                data: Some("AAAA".to_string()),
                uri: None,
                mime_type: "audio/wav".to_string(),
            },
            video_part(None, Some("AAAA")),
        ])];
        let converted = convert_video_parts_with_dir(&messages, tmp.path()).await;
        assert_eq!(converted.len(), 1);
        // The video became plugin text ...
        let text = text_parts(&converted).join("\n");
        assert!(text.contains("[media-assist:video]"), "text: {text}");
        // ... while image and audio parts stay untouched.
        assert!(converted[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Image { .. })));
        assert!(converted[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Audio { .. })));
        assert!(!converted[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Video { .. })));
    }

    #[tokio::test]
    async fn convert_video_parts_without_plugin_strips_video_only() {
        // No plugin installed: the video becomes the placeholder text while
        // image and audio parts stay untouched.
        let tmp = tempfile::tempdir().unwrap();
        let messages = vec![msg_with_content(vec![
            MCPContent::Image {
                data: Some("AAAA".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
            video_part(None, Some("AAAA")),
        ])];
        let converted = convert_video_parts_with_dir(&messages, tmp.path()).await;
        assert!(converted[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Image { .. })));
        assert!(!converted[0]
            .content
            .iter()
            .any(|p| matches!(p, MCPContent::Video { .. })));
        assert!(
            text_parts(&converted)
                .iter()
                .any(|t| t.contains("Multimodal video was stripped")),
            "{:?}",
            text_parts(&converted)
        );
    }
}
