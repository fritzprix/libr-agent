//! Voice session orchestration (#3890): `media__voiceConverse` turns and
//! composer clips.
//!
//! One recording can be active at a time per app instance (microphone and
//! speaker are shared hardware). [`begin`] acquires the slot, [`signal`] feeds
//! the UI's finish/cancel buttons, and the slot is always released when the
//! recording ends — the microphone stream is dropped inside
//! [`crate::voice::audio::record`] before this returns (NFR-2).
//!
//! Progress is streamed to the frontend as Tauri events:
//! - `voice:level` — RMS per ~50 ms frame (waveform bars)
//! - `voice:converse-state` — phase transitions + 1 Hz countdown for the chat card

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;

use crate::voice::audio::{self, CaptureRequest, CaptureStatus, RecordedClip};
// Re-exported so callers can signal a recording as `session::Control`.
pub use crate::voice::audio::Control;
use crate::voice::{model_manager, tts};

/// Tauri event names (contract: `.libragent/tmp/VOICE-CONTRACT-3890.md` §1.3).
pub const EVENT_LEVEL: &str = "voice:level";
pub const EVENT_CONVERSE_STATE: &str = "voice:converse-state";

/// Who holds the single recording slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTarget {
    Converse,
    Composer,
}

struct ActiveRecording {
    target: ActiveTarget,
    control_tx: Sender<Control>,
}

static ACTIVE: Mutex<Option<ActiveRecording>> = Mutex::new(None);
static BUSY_MESSAGE: OnceLock<String> = OnceLock::new();

fn busy_message() -> &'static str {
    BUSY_MESSAGE.get_or_init(|| {
        "A voice recording is already in progress. Finish or cancel it first.".to_string()
    })
}

/// Acquire the recording slot. `Err` when another voice session is active.
pub fn begin(target: ActiveTarget) -> Result<Receiver<Control>, String> {
    let (tx, rx) = mpsc::channel();
    let mut slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_some() {
        return Err(busy_message().to_string());
    }
    *slot = Some(ActiveRecording {
        target,
        control_tx: tx,
    });
    Ok(rx)
}

/// Release the recording slot (idempotent; also used on panic paths).
pub fn end() {
    let mut slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    *slot = None;
}

/// `true` while a recording slot is held (converse or composer). Used for a
/// guided busy error before starting a new turn; [`begin`] stays the real fence.
pub fn is_busy() -> bool {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Signal the active recording (finish transcribes, cancel discards).
pub fn signal(control: Control) -> Result<(), String> {
    let slot = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    match slot.as_ref() {
        Some(active) => active
            .control_tx
            .send(control)
            .map_err(|_| "The active voice recording already ended.".to_string()),
        None => Err("No voice recording is active.".to_string()),
    }
}

/// The target holding the recording slot, when one is active. Lets the UI's
/// finish buttons end only the recording they belong to (a stale
/// "Done speaking" card must not end a composer recording, and vice versa).
pub fn active_target() -> Option<ActiveTarget> {
    ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|active| active.target)
}

/// Emit one Tauri event when a GUI app handle exists (headless: no-op).
fn emit(name: &str, payload: &serde_json::Value) {
    if let Some(handle) = crate::state::get_app_handle() {
        use tauri::Emitter;
        if let Err(e) = handle.emit(name, payload) {
            log::debug!("voice: emit {name} failed: {e}");
        }
    }
}

fn emit_level(target: ActiveTarget, session_id: Option<&str>, level: f32) {
    emit(
        EVENT_LEVEL,
        &serde_json::json!({
            "target": if target == ActiveTarget::Converse { "converse" } else { "composer" },
            "sessionId": session_id,
            "level": (level * 1000.0).round() / 1000.0,
        }),
    );
}

fn emit_converse_state(
    session_id: &str,
    phase: &str,
    speech: Option<&str>,
    remaining_seconds: Option<i64>,
    transcript: Option<&str>,
    error: Option<&str>,
) {
    emit(
        EVENT_CONVERSE_STATE,
        &serde_json::json!({
            "sessionId": session_id,
            "phase": phase,
            "speech": speech,
            "remainingSeconds": remaining_seconds,
            "transcript": transcript,
            "error": error,
        }),
    );
}

/// Everything [`run_converse`] needs for one turn.
#[derive(Debug, Clone)]
pub struct ConverseParams {
    pub session_id: String,
    /// Agent speech played via OS TTS before recording (`None` → record first).
    pub speech: Option<String>,
    pub listen_timeout_secs: u32,
    pub epd: bool,
    /// Resolved ASR language code (pack must be installed).
    pub lang: String,
    pub mic_device_id: Option<String>,
    pub tts_voice_id: Option<String>,
}

/// Everything [`run_composer_clip`] needs for one recording.
#[derive(Debug, Clone)]
pub struct ComposerParams {
    pub mic_device_id: Option<String>,
    pub epd: bool,
    /// Resolved ASR language code (transcript stays `None` when the pack is
    /// missing — raw audio is still returned).
    pub lang: String,
}

/// Result of one composer recording (FR-7 wire shape).
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerClip {
    /// Base64 of a 16 kHz mono WAV (empty when cancelled).
    pub wav_base64: String,
    /// Local transcript, or `None` when there was no speech / no pack.
    pub transcript: Option<String>,
    /// `ok` | `timeout` | `cancelled`.
    pub status: String,
}

/// The `you:/user:/status:` tool result (FR-1). Pure and unit-tested.
pub fn format_converse_result(speech: Option<&str>, user: &str, status: &str) -> String {
    format!(
        "you: {}\nuser: {}\nstatus: {}",
        speech.unwrap_or("").trim(),
        user.trim(),
        status
    )
}

fn status_label(status: CaptureStatus) -> &'static str {
    match status {
        CaptureStatus::Ok => "ok",
        CaptureStatus::Timeout => "timeout",
        CaptureStatus::Cancelled => "cancelled",
    }
}

/// One `media__voiceConverse` turn: TTS (optional) → record → transcribe.
///
/// Blocking: run inside `spawn_blocking`. The recording slot is held for the
/// whole turn and released on every exit path.
pub fn run_converse(params: ConverseParams) -> Result<String, String> {
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let control_rx = begin(ActiveTarget::Converse)?;
    // Release the slot on every exit path, including panics.
    let _guard = SlotGuard;

    // Phase 1 — agent speech via OS TTS, finished before recording starts
    // (sequential, no howling; FR-1).
    let speech_text = params.speech.clone().filter(|s| !s.trim().is_empty());
    if let Some(text) = speech_text.as_deref() {
        emit_converse_state(&params.session_id, "speaking", Some(text), None, None, None);
        match tts::speak_cancellable(text, params.tts_voice_id.as_deref(), &cancel_flag) {
            Ok(tts::SpeakOutcome::Done) => {}
            Ok(tts::SpeakOutcome::Cancelled) => {
                emit_converse_state(
                    &params.session_id,
                    "cancelled",
                    speech_text.as_deref(),
                    None,
                    None,
                    None,
                );
                return Ok(format_converse_result(
                    speech_text.as_deref(),
                    "",
                    "cancelled",
                ));
            }
            Err(e) => {
                emit_converse_state(
                    &params.session_id,
                    "error",
                    speech_text.as_deref(),
                    None,
                    None,
                    Some(&e),
                );
                return Err(e);
            }
        }
    }

    // Phase 2 — microphone recording with EPD + countdown events.
    emit_converse_state(
        &params.session_id,
        "listening",
        speech_text.as_deref(),
        Some(params.listen_timeout_secs as i64),
        None,
        None,
    );
    let started = Instant::now();
    let last_state_emit = Arc::new(Mutex::new(Instant::now()));
    let session_id = params.session_id.clone();
    let clip = audio::record(
        &CaptureRequest {
            device_id: params.mic_device_id.clone(),
            epd: params.epd,
            timeout_secs: params.listen_timeout_secs.clamp(1, 120),
        },
        control_rx,
        &|level| {
            emit_level(ActiveTarget::Converse, Some(session_id.as_str()), level);
            // 1 Hz countdown refresh for the chat card.
            let mut last = last_state_emit.lock().unwrap_or_else(|e| e.into_inner());
            if last.elapsed() >= Duration::from_millis(500) {
                *last = Instant::now();
                drop(last);
                let remaining = params
                    .listen_timeout_secs
                    .saturating_sub(started.elapsed().as_secs() as u32)
                    as i64;
                emit_converse_state(
                    &session_id,
                    "listening",
                    speech_text.as_deref(),
                    Some(remaining.max(0)),
                    None,
                    None,
                );
            }
        },
    )?;

    match clip.status {
        CaptureStatus::Cancelled => {
            emit_converse_state(
                &params.session_id,
                "cancelled",
                speech_text.as_deref(),
                None,
                None,
                None,
            );
            Ok(format_converse_result(
                speech_text.as_deref(),
                "",
                "cancelled",
            ))
        }
        CaptureStatus::Timeout => {
            // No valid speech within the deadline: normal end, empty user turn
            // so the agent can re-ask or wait (issue §6 Empty).
            emit_converse_state(
                &params.session_id,
                "done",
                speech_text.as_deref(),
                None,
                Some(""),
                None,
            );
            Ok(format_converse_result(
                speech_text.as_deref(),
                "",
                "timeout",
            ))
        }
        CaptureStatus::Ok => {
            emit_converse_state(
                &params.session_id,
                "transcribing",
                speech_text.as_deref(),
                None,
                None,
                None,
            );
            let transcript = transcribe_clip(&params.lang, &clip)?;
            emit_converse_state(
                &params.session_id,
                "done",
                speech_text.as_deref(),
                None,
                Some(&transcript),
                None,
            );
            Ok(format_converse_result(
                speech_text.as_deref(),
                &transcript,
                "ok",
            ))
        }
    }
}

/// Record one composer clip and (when possible) transcribe it (FR-7).
///
/// Blocking: run inside `spawn_blocking`.
pub fn run_composer_clip(
    params: ComposerParams,
    base_data_dir: &std::path::Path,
) -> Result<ComposerClip, String> {
    let control_rx = begin(ActiveTarget::Composer)?;
    let _guard = SlotGuard;

    let clip = audio::record(
        &CaptureRequest {
            device_id: params.mic_device_id.clone(),
            epd: params.epd,
            timeout_secs: audio::MAX_CLIP_SECS,
        },
        control_rx,
        &|level| emit_level(ActiveTarget::Composer, None, level),
    )?;

    if clip.status == CaptureStatus::Cancelled {
        return Ok(ComposerClip {
            wav_base64: String::new(),
            transcript: None,
            status: "cancelled".to_string(),
        });
    }

    let wav = audio::encode_wav(&clip.samples_16k);
    let wav_base64 = base64::engine::general_purpose::STANDARD.encode(&wav);

    // Transcript is best-effort: missing pack or no speech → `None` and the
    // frontend still sends the raw audio (FR-7 / decision #16).
    let transcript = if clip.speech_detected {
        transcribe_clip_optional(&params.lang, base_data_dir, &clip)?
    } else {
        None
    };

    Ok(ComposerClip {
        wav_base64,
        transcript,
        status: status_label(clip.status).to_string(),
    })
}

/// Transcribe with the installed pack; error when the pack vanished mid-turn.
fn transcribe_clip(lang: &str, clip: &RecordedClip) -> Result<String, String> {
    let base = crate::session::get_session_manager()?
        .get_base_data_dir()
        .clone();
    transcribe_clip_with(lang, &base, clip)
}

fn transcribe_clip_optional(
    lang: &str,
    base_data_dir: &std::path::Path,
    clip: &RecordedClip,
) -> Result<Option<String>, String> {
    match model_manager::installed_model_paths(base_data_dir, lang) {
        Some(_) => transcribe_clip_with(lang, base_data_dir, clip).map(Some),
        None => Ok(None),
    }
}

fn transcribe_clip_with(
    lang: &str,
    base_data_dir: &std::path::Path,
    clip: &RecordedClip,
) -> Result<String, String> {
    let (model, vad) = model_manager::installed_model_paths(base_data_dir, lang)
        .ok_or_else(|| missing_pack_message(lang))?;
    let models = crate::voice::asr::load_models(&model, &vad)?;
    crate::voice::asr::transcribe(&models, lang, &clip.samples_16k)
}

/// FR-3 error when the selected language pack is not installed.
pub fn missing_pack_message(lang: &str) -> String {
    format!(
        "The speech recognition language pack ({lang}) is not installed. Download it in Settings > Voice, then try again."
    )
}

/// Releases the recording slot when a scope exits (including panics).
struct SlotGuard;

impl Drop for SlotGuard {
    fn drop(&mut self) {
        end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_format_is_stable() {
        assert_eq!(
            format_converse_result(Some("일정 추가할까요?"), "네, 5시에", "ok"),
            "you: 일정 추가할까요?\nuser: 네, 5시에\nstatus: ok"
        );
        // Omitted speech keeps the key with an empty value (FR-1).
        assert_eq!(
            format_converse_result(None, "", "timeout"),
            "you: \nuser: \nstatus: timeout"
        );
        assert_eq!(
            format_converse_result(Some("hi"), "", "cancelled"),
            "you: hi\nuser: \nstatus: cancelled"
        );
    }

    #[test]
    fn slot_is_single_and_releasable() {
        // Slots are process-global; run this serially-safe by acquiring and
        // releasing before any other test could (cargo test threads share the
        // static, so use a dedicated lock here).
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let rx = begin(ActiveTarget::Converse).expect("first acquire");
        assert_eq!(active_target(), Some(ActiveTarget::Converse));
        assert!(
            begin(ActiveTarget::Composer).is_err(),
            "second acquire must be busy"
        );
        // Signal reaches the holder.
        signal(Control::Cancel).expect("signal");
        assert!(matches!(rx.try_recv(), Ok(Control::Cancel)));
        end();
        // After release the slot is free again.
        assert_eq!(active_target(), None);
        drop(begin(ActiveTarget::Composer).expect("re-acquire"));
        end();
    }

    #[test]
    fn signal_without_active_recording_errors() {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        end();
        assert!(signal(Control::Finish).is_err());
    }
}
