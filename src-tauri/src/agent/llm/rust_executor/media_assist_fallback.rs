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
use std::collections::HashSet;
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

/// The remembered route plus the MIME types confirmed rejected on it
/// (#3864). One route is remembered at a time; a route change or
/// [`clear_strip_route_memory`] resets the whole entry.
type StripRouteMemory = Option<(String, HashSet<String>)>;

static REMEMBERED_STRIP_ROUTE_KEY: LazyLock<Mutex<StripRouteMemory>> =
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

/// Confirm `mimes` as rejected by the `(provider, model)` route (#3864):
/// outbound payloads for this route pre-strip/convert exactly these MIME
/// types and leave every other media type untouched. Confirmations on the
/// same route union; a route change or [`clear_strip_route_memory`] resets
/// the memory.
pub fn confirm_strip_mimes_for_route(provider: &str, model: &str, mimes: &[String]) {
    let key = media_assist_capability_route_key(provider, model);
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return;
    };
    let stale = match guard.as_ref() {
        Some((route, _)) => *route != key,
        None => true,
    };
    if stale {
        *guard = Some((key, HashSet::new()));
    }
    if let Some((_, confirmed)) = guard.as_mut() {
        for mime in mimes {
            let normalized = mime.trim().to_lowercase();
            if !normalized.is_empty() {
                confirmed.insert(normalized);
            }
        }
    }
}

/// True when outbound messages for this route should be pre-converted/stripped.
/// Changing provider or model clears the remembered route.
pub fn should_strip_for_route(provider: &str, model: &str) -> bool {
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return false;
    };
    let Some((ref remembered, _)) = *guard else {
        return false;
    };
    let key = media_assist_capability_route_key(provider, model);
    if key != *remembered {
        *guard = None;
        return false;
    }
    true
}

/// The MIME types confirmed rejected on this route (#3864). Empty when the
/// route is unknown or the memory moved to a different route.
pub fn confirmed_strip_mimes_for_route(provider: &str, model: &str) -> HashSet<String> {
    let Ok(mut guard) = REMEMBERED_STRIP_ROUTE_KEY.lock() else {
        return HashSet::new();
    };
    let key = media_assist_capability_route_key(provider, model);
    match guard.as_mut() {
        Some((route, mimes)) if *route == key => mimes.clone(),
        Some(_) => {
            *guard = None;
            HashSet::new()
        }
        None => HashSet::new(),
    }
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

/// FR-8 (#3890): when the message already carries a local ASR transcript
/// (`[voice input]: <non-empty text>`), stripped audio no longer needs the
/// media-assist plugin placeholder — the transcript text carries the content.
/// Audio is then dropped from the stripped set; when nothing else was stripped
/// the caller omits the placeholder entirely. Raw-audio-only messages (no
/// transcript) keep the existing plugin guidance.
fn effective_stripped_modality(
    content: &[MCPContent],
    stripped: StrippedModalities,
) -> StrippedModalities {
    let has_transcript = content.iter().any(|part| {
        matches!(part, MCPContent::Text { text } if crate::voice::has_voice_transcript_text(text))
    });
    if stripped.audio && has_transcript {
        StrippedModalities {
            audio: false,
            ..stripped
        }
    } else {
        stripped
    }
}

pub fn strip_multimodal_content(content: &[MCPContent]) -> Vec<MCPContent> {
    let stripped = collect_stripped_modalities(content);
    if !stripped.any() {
        return content.to_vec();
    }
    // FR-8 (#3890): a local ASR transcript already carries the audio content.
    let effective = effective_stripped_modality(content, stripped);
    let mut kept: Vec<MCPContent> = content
        .iter()
        .filter(|part| !is_multimodal_part(part))
        .cloned()
        .collect();
    if effective.any() {
        kept.push(MCPContent::Text {
            text: build_media_assist_placeholder(effective),
        });
    }
    kept
}

/// Drop the media parts of `content` whose normalized MIME type is in
/// `target` (#3864); `None` drops every media part. Text parts survive and a
/// placeholder naming the removed kinds is appended.
fn strip_multimodal_content_filtered(
    content: &[MCPContent],
    target: Option<&HashSet<String>>,
) -> Vec<MCPContent> {
    if !content
        .iter()
        .any(|part| media_part_in_target(part, target))
    {
        return content.to_vec();
    }
    let mut stripped = StrippedModalities::default();
    let mut kept: Vec<MCPContent> = Vec::with_capacity(content.len());
    for part in content {
        if media_part_in_target(part, target) {
            match part {
                MCPContent::Image { .. } => stripped.image = true,
                MCPContent::Audio { .. } => stripped.audio = true,
                MCPContent::Video { .. } => stripped.video = true,
                _ => {}
            }
        } else {
            kept.push(part.clone());
        }
    }
    // FR-8 (#3890): transcript-bearing audio strips silently (no placeholder).
    let effective = effective_stripped_modality(content, stripped);
    if effective.any() {
        kept.push(MCPContent::Text {
            text: build_media_assist_placeholder(effective),
        });
    }
    kept
}

pub fn strip_multimodal_from_messages(messages: &[Message]) -> Vec<Message> {
    strip_multimodal_from_messages_filtered(messages, None)
}

/// [`strip_multimodal_from_messages`] that only drops the MIME types in
/// `target`; every other media type passes through untouched (#3864).
pub fn strip_multimodal_from_messages_filtered(
    messages: &[Message],
    target: Option<&HashSet<String>>,
) -> Vec<Message> {
    messages
        .iter()
        .map(|message| {
            if !message
                .content
                .iter()
                .any(|part| media_part_in_target(part, target))
            {
                return message.clone();
            }
            let mut next = message.clone();
            next.content = strip_multimodal_content_filtered(&message.content, target);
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

/// Normalized MIME type of a media part (#3864): trimmed, parameters after
/// `;` dropped, lowercased. An empty MIME falls back to the modality
/// default (`image/png` / `audio/wav` / `video/mp4`), matching what
/// `llm-client` serializes. Non-media parts yield an empty string.
pub fn part_mime_type(part: &MCPContent) -> String {
    let (raw, default) = match part {
        MCPContent::Image { mime_type, .. } => (mime_type.as_str(), "image/png"),
        MCPContent::Audio { mime_type, .. } => (mime_type.as_str(), "audio/wav"),
        MCPContent::Video { mime_type, .. } => (mime_type.as_str(), "video/mp4"),
        _ => return String::new(),
    };
    let normalized = raw
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    if normalized.is_empty() {
        default.to_string()
    } else {
        normalized
    }
}

/// True when `part` is a media part whose normalized MIME type is in
/// `target` (#3864). `None` matches every media part.
fn media_part_in_target(part: &MCPContent, target: Option<&HashSet<String>>) -> bool {
    if !is_multimodal_part(part) {
        return false;
    }
    match target {
        None => true,
        Some(set) => set.contains(&part_mime_type(part)),
    }
}

/// MIME types present before the last assistant message (#3864): an earlier
/// media-bearing request on this thread completed, so these MIME types are
/// proven to work on the route.
fn prior_mime_types(messages: &[Message]) -> HashSet<String> {
    let Some(last_assistant) = last_assistant_index(messages) else {
        return HashSet::new();
    };
    messages[..last_assistant]
        .iter()
        .flat_map(|m| m.content.iter())
        .filter(|part| is_multimodal_part(part))
        .map(part_mime_type)
        .collect()
}

/// Distinct MIME types in `messages`, ordered from last added to earliest
/// (#3864).
fn distinct_mime_types_last_first(messages: &[Message]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for message in messages.iter().rev() {
        for part in message.content.iter().rev() {
            if !is_multimodal_part(part) {
                continue;
            }
            let mime = part_mime_type(part);
            if seen.insert(mime.clone()) {
                ordered.push(mime);
            }
        }
    }
    ordered
}

/// Distinct MIME types in the latest turn (after the last assistant
/// message), last added first (#3864). Empty when the latest turn carries
/// no media.
fn latest_turn_mime_types_last_first(messages: &[Message]) -> Vec<String> {
    let start = last_assistant_index(messages).map(|i| i + 1).unwrap_or(0);
    distinct_mime_types_last_first(&messages[start..])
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
    prepare_retry_with_filter(messages, base_data_dir, docker_isolated, None).await
}

/// Like [`prepare_messages_for_media_assist_retry_with_dir`], but only media
/// parts whose normalized MIME type is in `target` are converted/stripped;
/// every other media type passes through untouched (#3864).
pub async fn prepare_messages_for_target_mimes_with_dir(
    messages: &[Message],
    base_data_dir: Option<&Path>,
    docker_isolated: bool,
    target: &HashSet<String>,
) -> (Vec<Message>, bool) {
    prepare_retry_with_filter(messages, base_data_dir, docker_isolated, Some(target)).await
}

async fn prepare_retry_with_filter(
    messages: &[Message],
    base_data_dir: Option<&Path>,
    docker_isolated: bool,
    target: Option<&HashSet<String>>,
) -> (Vec<Message>, bool) {
    if docker_isolated {
        return (
            strip_multimodal_from_messages_filtered(messages, target),
            false,
        );
    }
    let Some(base_dir) = base_data_dir else {
        return (
            strip_multimodal_from_messages_filtered(messages, target),
            false,
        );
    };
    let status = media_assist::load_status(base_dir);
    if !status.installed {
        return (
            strip_multimodal_from_messages_filtered(messages, target),
            false,
        );
    }

    let mut used_plugin = false;
    let mut next_messages = Vec::with_capacity(messages.len());

    for message in messages {
        if !message
            .content
            .iter()
            .any(|part| media_part_in_target(part, target))
        {
            next_messages.push(message.clone());
            continue;
        }
        let mut next_content = Vec::with_capacity(message.content.len());
        let mut failed_strip = StrippedModalities::default();

        for part in &message.content {
            if !media_part_in_target(part, target) {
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
            // FR-8 (#3890): transcript-bearing audio strips silently.
            let effective = effective_stripped_modality(&message.content, failed_strip);
            if effective.any() {
                next_content.push(MCPContent::Text {
                    text: build_media_assist_placeholder(effective),
                });
            }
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

/// [`prepare_messages_for_target_mimes_with_dir`] with plugin availability
/// resolved from the session, mirroring
/// [`prepare_messages_for_media_assist_retry`]: Docker/Harbor sessions and
/// machines without the plugin simply strip the target MIME types (#3864).
pub async fn prepare_messages_for_target_mimes(
    messages: &[Message],
    session_id: &str,
    target: &HashSet<String>,
) -> (Vec<Message>, bool) {
    let docker_isolated =
        !session_id.trim().is_empty() && is_session_docker_isolated(session_id).await;
    let base_dir = get_session_manager()
        .ok()
        .map(|mgr| mgr.get_base_data_dir().clone());
    prepare_messages_for_target_mimes_with_dir(
        messages,
        base_dir.as_deref(),
        docker_isolated,
        target,
    )
    .await
}

/// The next attempt of the per-MIME probe→confirm sequence (#3864).
pub enum ProbeOutcome {
    /// Retry with these messages. On success the caller confirms
    /// `confirm_on_success` in the route memory; an empty list confirms
    /// nothing (the #3858 latest-turn-only case).
    Retry {
        messages: Vec<Message>,
        confirm_on_success: Vec<String>,
    },
    /// The plan is exhausted; the caller surfaces the rejection error.
    Done,
}

/// Per-MIME probe→confirm state for one multimodal rejection (#3864).
///
/// Built from the outbound messages at the moment the provider rejected
/// them. The candidate MIME types come from the request's own parts, never
/// from the error text: a provider that answers `"Failed to load image or
/// audio file"` for a `video/mp4` rejection cannot be keyword-parsed into
/// the failing MIME type.
///
/// - Latest turn carries MIME types that already succeeded earlier
///   (#3858): redact the latest turn only, confirm nothing.
/// - Latest turn carries unproven MIME types: probe one at a time, last
///   added first — strip only the candidate from the original messages and
///   let the caller retry. A retry that succeeds confirms exactly that
///   candidate; with more than one candidate and no single-MIME success,
///   the unproven candidates are stripped together and confirmed together.
/// - Text-only latest turn with media earlier in the request: probe every
///   MIME type in the request, last added first.
pub struct MediaRejectionProbe {
    original: Vec<Message>,
    candidates: Vec<String>,
    probed: HashSet<String>,
    combined_done: bool,
    latest_turn_only: bool,
    latest_turn_used: bool,
}

impl MediaRejectionProbe {
    pub fn new(messages: &[Message]) -> Self {
        let latest = latest_turn_mime_types_last_first(messages);
        let prior = prior_mime_types(messages);
        let unproven: Vec<String> = latest
            .iter()
            .filter(|mime| !prior.contains(*mime))
            .cloned()
            .collect();
        let (latest_turn_only, candidates) = if !latest.is_empty() && unproven.is_empty() {
            // Every latest-turn MIME already succeeded earlier (#3858).
            (true, Vec::new())
        } else if !unproven.is_empty() {
            (false, unproven)
        } else {
            // Text-only latest turn; the request's own history media is
            // what the provider now rejects (#3864).
            (false, distinct_mime_types_last_first(messages))
        };
        Self {
            original: messages.to_vec(),
            candidates,
            probed: HashSet::new(),
            combined_done: false,
            latest_turn_only,
            latest_turn_used: false,
        }
    }

    /// Compute the next attempt. The caller invokes this only after a clean
    /// multimodal rejection: [`should_attempt_media_assist_fallback`] was
    /// true for the failed attempt and no stream delta was emitted, so a
    /// retry cannot duplicate the turn.
    pub async fn next(&mut self, session_id: &str) -> ProbeOutcome {
        if self.latest_turn_only {
            if self.latest_turn_used {
                return ProbeOutcome::Done;
            }
            self.latest_turn_used = true;
            return ProbeOutcome::Retry {
                messages: redact_latest_turn_media(&self.original),
                confirm_on_success: Vec::new(),
            };
        }
        if let Some(candidate) = self
            .candidates
            .iter()
            .find(|mime| !self.probed.contains(*mime))
        {
            self.probed.insert(candidate.clone());
            let target: HashSet<String> = std::iter::once(candidate.clone()).collect();
            let (messages, _used_plugin) =
                prepare_messages_for_target_mimes(&self.original, session_id, &target).await;
            return ProbeOutcome::Retry {
                messages,
                confirm_on_success: vec![candidate.clone()],
            };
        }
        if self.candidates.len() > 1 && !self.combined_done {
            // No single-MIME probe succeeded: strip all unproven candidates
            // together and confirm them only if this attempt succeeds.
            self.combined_done = true;
            let target: HashSet<String> = self.candidates.iter().cloned().collect();
            let (messages, _used_plugin) =
                prepare_messages_for_target_mimes(&self.original, session_id, &target).await;
            return ProbeOutcome::Retry {
                messages,
                confirm_on_success: self.candidates.clone(),
            };
        }
        ProbeOutcome::Done
    }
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
mod tests;
