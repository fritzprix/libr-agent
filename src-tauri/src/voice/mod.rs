//! Local voice conversation support (#3890).
//!
//! Host-audio stack for `media__voiceConverse` and the composer microphone
//! button: microphone capture (cpal), energy-based end-point detection (EPD),
//! on-device ASR (tinyasr INT4 Zipformer language packs managed by
//! [`model_manager`]), and OS-native text-to-speech ([`tts`]).
//!
//! GUI-only by construction: headless builds never touch host audio devices.

#[cfg(feature = "gui")]
pub mod asr;
#[cfg(feature = "gui")]
pub mod audio;
#[cfg(feature = "gui")]
pub mod epd;
#[cfg(feature = "gui")]
pub mod model_manager;
#[cfg(feature = "gui")]
pub mod session;
#[cfg(feature = "gui")]
pub mod tts;

use crate::models::voice_settings::VoiceSettings;

/// Stable wire prefix for user voice messages (FR-7/FR-8). Deliberately a
/// fixed English literal so backend fallback detection and the LLM hint work
/// in every UI locale; the frontend sends exactly this prefix.
pub const VOICE_INPUT_PREFIX: &str = "[voice input]";
/// Prefix variant carrying a transcript: `[voice input]: <text>`.
pub const VOICE_INPUT_PREFIX_WITH_TEXT: &str = "[voice input]:";

/// UI languages that map 1:1 onto a TinyASR language code.
const DIRECT_UI_LANGUAGES: [&str; 8] = ["ko", "en", "ja", "zh", "de", "es", "fr", "pt"];

/// Resolves the ASR language code for a tool call (FR-3): the explicit
/// `voiceSettings.asrLanguage` wins; otherwise the app UI language is mapped
/// (ko/en/ja/zh/de/es/fr/pt → same code, anything else → `en`).
pub fn resolve_asr_language(settings: &VoiceSettings, ui_language: &str) -> String {
    if let Some(explicit) = settings
        .asr_language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return normalize_language_code(explicit);
    }
    let ui = normalize_language_code(ui_language);
    let base = ui.split(['-', '_']).next().unwrap_or("en");
    if DIRECT_UI_LANGUAGES.contains(&base) {
        base.to_string()
    } else {
        "en".to_string()
    }
}

/// Lowercases and normalizes separators so `KO`, `zh-Hans`, `PT_br` compare
/// consistently (tinyasr treats `-` and `_` as equal, case-insensitive).
pub fn normalize_language_code(code: &str) -> String {
    code.trim().to_ascii_lowercase()
}

/// `true` when `text` is a voice-input message text carrying a non-empty
/// transcript (FR-8): starts with `[voice input]:` and has content after it.
pub fn has_voice_transcript_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    match trimmed.strip_prefix(VOICE_INPUT_PREFIX_WITH_TEXT) {
        Some(rest) => !rest.trim().is_empty(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_language_wins_and_is_normalized() {
        let settings = VoiceSettings {
            asr_language: Some(" KO ".to_string()),
            ..Default::default()
        };
        assert_eq!(resolve_asr_language(&settings, "en"), "ko");
    }

    #[test]
    fn ui_language_maps_directly_and_falls_back_to_english() {
        let settings = VoiceSettings::default();
        assert_eq!(resolve_asr_language(&settings, "ja"), "ja");
        assert_eq!(resolve_asr_language(&settings, "pt-BR"), "pt");
        assert_eq!(resolve_asr_language(&settings, "de"), "de");
        assert_eq!(resolve_asr_language(&settings, "xx"), "en");
        assert_eq!(resolve_asr_language(&settings, ""), "en");
    }

    #[test]
    fn voice_transcript_detection() {
        assert!(has_voice_transcript_text(
            "[voice input]: 오후 5시에 팀 싱크"
        ));
        assert!(has_voice_transcript_text("  [voice input]: hello"));
        assert!(!has_voice_transcript_text("[voice input]:    "));
        assert!(!has_voice_transcript_text("[voice input]"));
        assert!(!has_voice_transcript_text("hello [voice input]: x"));
        assert!(!has_voice_transcript_text(""));
    }
}
