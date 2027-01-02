//! Tauri commands for the Voice settings tab and the composer microphone
//! button (#3890). All blocking work (downloads, cpal capture, tinyasr
//! inference, OS TTS) runs on `spawn_blocking` so the async runtime stays free.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::models::voice_settings::VoiceSettings;
use crate::repositories::settings_repository::SettingsRepository;
use crate::session::get_session_manager;
use crate::voice::audio::{self, VoiceDeviceInfo};
use crate::voice::model_manager::{self, PackInfo};
use crate::voice::session::{self, ComposerClip, ComposerParams, ConverseParams};
use crate::voice::tts;

fn base_data_dir() -> Result<std::path::PathBuf, String> {
    Ok(get_session_manager()?.get_base_data_dir().clone())
}

fn http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(concat!(
            "LibrAgent/",
            env!("CARGO_PKG_VERSION"),
            " (voice packs)"
        ))
        .build()
        .map_err(|e| format!("HTTP client unavailable: {e}"))
}

/// Read the `uiLanguage` settings row (stored as a JSON string).
async fn read_ui_language() -> Option<String> {
    let repo = crate::state::try_get_settings_repository()?;
    let model = repo.get("uiLanguage").await.ok()??;
    let value = serde_json::from_str::<serde_json::Value>(&model.value).ok()?;
    value
        .as_str()
        .map(str::to_string)
        .or_else(|| serde_json::from_str::<String>(&model.value).ok())
}

/// Resolve the ASR language: the explicit voice setting wins, else the UI
/// language mapping (FR-3).
async fn resolve_asr_language() -> String {
    let settings = VoiceSettings::load_global().await;
    let ui_language = read_ui_language().await.unwrap_or_default();
    crate::voice::resolve_asr_language(&settings, &ui_language)
}

#[tauri::command]
pub async fn voice_list_packs() -> Result<Vec<PackInfo>, String> {
    let base = base_data_dir()?;
    let http = http_client()?;
    let manifest = model_manager::load_manifest(&base, &http).await?;
    Ok(model_manager::list_packs(&base, &manifest))
}

/// Throttled progress reporter → `voice:download-progress`.
struct ProgressEmitter {
    lang: String,
    last_emit: Mutex<Instant>,
}

impl ProgressEmitter {
    fn emit_state(&self, state: &str, received: u64, total: Option<u64>, error: Option<&str>) {
        let mut last = self.last_emit.lock().unwrap_or_else(|e| e.into_inner());
        // Download ticks arrive per 64 KiB chunk; cap UI updates at ~10 Hz.
        if state == "downloading" && last.elapsed() < Duration::from_millis(100) {
            return;
        }
        *last = Instant::now();
        drop(last);
        let percent = match total {
            Some(t) if t > 0 => Some(((received as f64 / t as f64) * 1000.0).round() / 10.0),
            _ => None,
        };
        if let Some(handle) = crate::state::get_app_handle() {
            use tauri::Emitter;
            let _ = handle.emit(
                "voice:download-progress",
                serde_json::json!({
                    "lang": self.lang,
                    "receivedBytes": received,
                    "totalBytes": total,
                    "percent": percent,
                    "state": state,
                    "error": error,
                }),
            );
        }
    }
}

#[tauri::command]
pub async fn voice_download_pack(lang: String) -> Result<PackInfo, String> {
    let base = base_data_dir()?;
    let http = http_client()?;
    let manifest = model_manager::load_manifest(&base, &http).await?;
    let emitter = ProgressEmitter {
        lang: lang.clone(),
        last_emit: Mutex::new(Instant::now()),
    };
    emitter.emit_state("downloading", 0, None, None);
    let result = model_manager::install_pack(&base, &http, &manifest, &lang, &|progress| {
        emitter.emit_state(
            "downloading",
            progress.received_bytes,
            progress.total_bytes,
            None,
        );
    })
    .await;
    match &result {
        Ok(_) => emitter.emit_state("done", 0, None, None),
        Err(e) => emitter.emit_state("error", 0, None, Some(e)),
    }
    result
}

#[tauri::command]
pub async fn voice_delete_pack(lang: String) -> Result<(), String> {
    let base = base_data_dir()?;
    tokio::task::spawn_blocking(move || model_manager::delete_pack(&base, &lang))
        .await
        .map_err(|e| format!("task failed: {e}"))?
}

#[tauri::command]
pub async fn voice_list_input_devices() -> Result<Vec<VoiceDeviceInfo>, String> {
    tokio::task::spawn_blocking(audio::list_input_devices)
        .await
        .map_err(|e| format!("task failed: {e}"))?
}

#[tauri::command]
pub async fn voice_list_tts_voices() -> Vec<VoiceDeviceInfo> {
    tokio::task::spawn_blocking(tts::list_voices)
        .await
        .unwrap_or_default()
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MicTestResult {
    pub peak_level: f32,
    pub seconds: f32,
}

#[tauri::command]
pub async fn voice_test_tts(text: String, voice_id: Option<String>) -> Result<(), String> {
    tokio::task::spawn_blocking(move || tts::speak(&text, voice_id.as_deref()))
        .await
        .map_err(|e| format!("task failed: {e}"))?
}

/// Record a short sample for the Settings > Voice mic test (up to 8 s; EPD
/// ends it ~1.5 s after the user stops talking). The test keeps its own control
/// channel alive so it never cancels itself.
#[tauri::command]
pub async fn voice_test_mic(device_id: Option<String>) -> Result<MicTestResult, String> {
    let (_control_tx, control_rx) = std::sync::mpsc::channel();
    let result = tokio::task::spawn_blocking(move || {
        audio::record(
            &audio::CaptureRequest {
                device_id,
                epd: true,
                timeout_secs: 8,
            },
            control_rx,
            &|_level| {},
        )
    })
    .await
    .map_err(|e| format!("task failed: {e}"))??;
    Ok(MicTestResult {
        peak_level: (result.peak_level * 1000.0).round() / 1000.0,
        seconds: (result.duration_secs * 10.0).round() / 10.0,
    })
}

/// Composer microphone recording (FR-7): blocks until EPD/timeout/manual stop,
/// returns the WAV + best-effort transcript.
#[tauri::command]
pub async fn voice_record_clip(
    device_id: Option<String>,
    epd: Option<bool>,
) -> Result<ComposerClip, String> {
    let base = base_data_dir()?;
    let lang = resolve_asr_language().await;
    let settings = VoiceSettings::load_global().await;
    let device_id = device_id.or_else(|| settings.mic_device_id.clone());
    tokio::task::spawn_blocking(move || {
        session::run_composer_clip(
            ComposerParams {
                mic_device_id: device_id,
                epd: epd.unwrap_or(true),
                lang,
            },
            &base,
        )
    })
    .await
    .map_err(|e| format!("task failed: {e}"))?
}

/// End the active composer recording: `finish` keeps the audio, `cancel` drops it.
/// Only ends a COMPOSER recording — a running voice conversation is untouched.
#[tauri::command]
pub async fn voice_stop_recording(mode: String) -> Result<(), String> {
    if session::active_target() != Some(session::ActiveTarget::Composer) {
        return Err("No composer voice recording is active.".to_string());
    }
    let control = match mode.as_str() {
        "cancel" => session::Control::Cancel,
        _ => session::Control::Finish,
    };
    session::signal(control)
}

/// Chat card "Done speaking": end the ACTIVE `media__voiceConverse` recording
/// early. Only ends a converse recording — a composer clip is untouched.
#[tauri::command]
pub async fn voice_finish_listening() -> Result<(), String> {
    if session::active_target() != Some(session::ActiveTarget::Converse) {
        return Err("No voice conversation is active.".to_string());
    }
    session::signal(session::Control::Finish)
}

/// Chat card "Cancel": stop TTS + recording of the active voice session.
#[tauri::command]
pub async fn voice_cancel() -> Result<(), String> {
    session::signal(session::Control::Cancel)
}

/// Settings bundle for one `media__voiceConverse` call (MCP handler input):
/// resolved ASR language, microphone device, TTS voice.
pub async fn converse_settings() -> Result<(String, Option<String>, Option<String>), String> {
    let settings = VoiceSettings::load_global().await;
    let lang = resolve_asr_language().await;
    Ok((lang, settings.mic_device_id, settings.tts_voice_id))
}

/// Params builder for `media__voiceConverse` (used by the MCP handler).
pub fn converse_params(
    session_id: String,
    speech: Option<String>,
    listen_timeout_secs: u32,
    epd: bool,
    lang: String,
    mic_device_id: Option<String>,
    tts_voice_id: Option<String>,
) -> ConverseParams {
    ConverseParams {
        session_id,
        speech,
        listen_timeout_secs,
        epd,
        lang,
        mic_device_id,
        tts_voice_id,
    }
}
