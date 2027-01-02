//! Backend model of the `voiceSettings` settings row (#3890).
//!
//! Schema and defaults live here. Stored JSON may be missing fields, hold
//! values of the wrong type, or not parse at all; [`VoiceSettings::from_stored`]
//! always returns a complete object, falling back per field.
//!
//! The frontend's `VoiceSettings` type is generated from this model
//! (`src/lib/generated/`); `ts_bindings` fails when the checked-in file is stale.

use crate::repositories::settings_repository::SettingsRepository;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

const SETTINGS_KEY: &str = "voiceSettings";

/// Voice conversation preferences: ASR language, microphone device, TTS voice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    /// Explicit ASR language code (e.g. `"ko"`). `None` follows the app UI
    /// language (mapped in `crate::voice::resolve_asr_language`).
    pub asr_language: Option<String>,
    /// Selected microphone input device id. `None` = system default input.
    pub mic_device_id: Option<String>,
    /// Selected OS TTS voice id. `None` = OS default voice.
    pub tts_voice_id: Option<String>,
}

fn trimmed_field(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

impl VoiceSettings {
    /// Normalizes stored JSON: unknown/broken shapes fall back to defaults.
    pub fn from_stored(raw: Option<&str>) -> Self {
        let Some(raw) = raw else {
            return Self::default();
        };
        let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
            return Self::default();
        };
        Self {
            asr_language: trimmed_field(&map, "asrLanguage"),
            mic_device_id: trimmed_field(&map, "micDeviceId"),
            tts_voice_id: trimmed_field(&map, "ttsVoiceId"),
        }
    }

    /// Reads and normalizes the stored row; defaults when the repository is
    /// not initialized yet or the read fails.
    pub async fn load(repo: &impl SettingsRepository) -> Self {
        match repo.get(SETTINGS_KEY).await {
            Ok(Some(model)) => Self::from_stored(Some(&model.value)),
            _ => Self::default(),
        }
    }

    /// [`Self::load`] through the global repository.
    pub async fn load_global() -> Self {
        match crate::state::try_get_settings_repository() {
            Some(repo) => Self::load(repo).await,
            None => Self::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_row_and_broken_json_yield_defaults() {
        let defaults = VoiceSettings::default();
        assert_eq!(VoiceSettings::from_stored(None), defaults);
        assert_eq!(VoiceSettings::from_stored(Some("{not json")), defaults);
        assert_eq!(VoiceSettings::from_stored(Some("[1]")), defaults);
        assert_eq!(VoiceSettings::from_stored(Some("{}")), defaults);
    }

    #[test]
    fn stored_values_are_trimmed_and_empty_strings_cleared() {
        let stored = r#"{"asrLanguage":" ko ","micDeviceId":"  ","ttsVoiceId":42}"#;
        let settings = VoiceSettings::from_stored(Some(stored));
        assert_eq!(settings.asr_language.as_deref(), Some("ko"));
        assert_eq!(settings.mic_device_id, None);
        assert_eq!(settings.tts_voice_id, None);
    }
}

/// Checked-in TS types for the frontend. `UPDATE_TS_BINDINGS=1` rewrites them;
/// otherwise a stale file fails the test.
#[cfg(test)]
mod ts_bindings {
    use super::VoiceSettings;
    use std::path::Path;
    use ts_rs::{Config, TS};

    const OUT_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/lib/generated");

    #[test]
    fn voice_settings_bindings_are_current() {
        let cfg = Config::new().with_large_int("number");
        let path = Path::new(OUT_DIR).join(VoiceSettings::output_path().expect("exportable type"));
        let expected = VoiceSettings::export_to_string(&cfg).expect("bindings");
        if std::env::var_os("UPDATE_TS_BINDINGS").is_some() {
            std::fs::write(&path, &expected).expect("write bindings");
            return;
        }
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        assert_eq!(
            current,
            expected,
            "{} is stale; run `UPDATE_TS_BINDINGS=1 pnpm rust:test --lib ts_bindings`",
            path.display()
        );
    }
}
