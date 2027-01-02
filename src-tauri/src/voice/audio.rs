//! Microphone capture for local voice conversation (#3890).
//!
//! Records mono audio through `cpal`, converts whatever sample rate/channel
//! layout the device reports into 16 kHz mono f32 (tinyasr's input format),
//! streams RMS levels for the UI waveform, and applies the energy EPD state
//! machine ([`crate::voice::epd`]) to end turns. The stream is always dropped
//! before returning so the microphone is released immediately (NFR-2).

use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};

use crate::voice::epd::{Epd, EpdEvent};

/// tinyasr input format: 16 kHz mono f32 (see `tinyasr::SAMPLE_RATE`).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// EPD frame length: 50 ms of mono audio.
const EPD_FRAME_SECS: f32 = 0.05;
/// Hard ceiling for a composer clip (seconds); EPD usually ends much earlier.
pub const MAX_CLIP_SECS: u32 = 120;

/// Why a recording ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureStatus {
    /// Speech was recorded (EPD end, manual finish, or timeout after speech).
    Ok,
    /// The deadline passed without any detected speech.
    Timeout,
    /// The user (or UI) cancelled; audio is discarded.
    Cancelled,
}

/// Control signals from Tauri commands / UI buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// End recording now and transcribe what was captured.
    Finish,
    /// End recording now and discard the audio.
    Cancel,
}

/// One input device as shown in Settings > Voice.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// Result of one recording session.
#[derive(Debug, Clone)]
pub struct RecordedClip {
    /// Mono f32 at [`TARGET_SAMPLE_RATE`].
    pub samples_16k: Vec<f32>,
    pub status: CaptureStatus,
    pub peak_level: f32,
    pub speech_detected: bool,
    pub duration_secs: f32,
}

/// Options for one recording session.
#[derive(Debug, Clone)]
pub struct CaptureRequest {
    /// Device name from [`list_input_devices`]; `None` = system default.
    pub device_id: Option<String>,
    /// `true`: end ~1.5 s after speech onset→silence. `false`: record until
    /// the deadline or a [`Control::Finish`].
    pub epd: bool,
    /// Hard deadline in seconds (issue: `listen_timeout`, max 120).
    pub timeout_secs: u32,
}

/// Enumerate input devices (name-stable ids; cpal 0.15 has no persistent ids).
pub fn list_input_devices() -> Result<Vec<VoiceDeviceInfo>, String> {
    let host = cpal::default_host();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    let devices = host
        .input_devices()
        .map_err(|e| format!("Cannot enumerate input devices: {e}"))?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for device in devices {
        // Only devices that actually accept input are offered.
        let supports_input = device
            .supported_input_configs()
            .ok()
            .and_then(|mut configs| configs.next())
            .is_some();
        if !supports_input {
            continue;
        }
        let name = device
            .name()
            .map_err(|e| format!("Cannot read device name: {e}"))?;
        if name.trim().is_empty() {
            continue;
        }
        // Device names can repeat; keep ids unique with a numeric suffix.
        let id = if seen.contains(&name) {
            let mut n = 2;
            loop {
                let candidate = format!("{name}#{n}");
                if seen.insert(candidate.clone()) {
                    break candidate;
                }
                n += 1;
            }
        } else {
            seen.insert(name.clone());
            name.clone()
        };
        out.push(VoiceDeviceInfo {
            is_default: name == default_name,
            id,
            name,
        });
    }
    Ok(out)
}

fn resolve_device(device_id: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    if let Some(wanted) = device_id.map(str::trim).filter(|s| !s.is_empty()) {
        // Stored ids are plain names; "#n" suffixes were disambiguation only.
        let base = wanted.split('#').next().unwrap_or(wanted);
        if let Ok(devices) = host.input_devices() {
            for device in devices {
                if let Ok(name) = device.name() {
                    if name == wanted || name == base {
                        return Ok(device);
                    }
                }
            }
        }
        // Stored device disappeared: fall back to the default instead of
        // failing the whole conversation.
        log::warn!("voice: input device '{wanted}' no longer available; using default");
    }
    host.default_input_device()
        .ok_or_else(|| "No microphone input device is available.".to_string())
}

fn config_for(device: &cpal::Device) -> Result<(StreamConfig, SampleFormat, u16, u32), String> {
    let config = device
        .default_input_config()
        .map_err(|e| format!("Microphone has no supported input config: {e}"))?;
    let channels = config.channels();
    let sample_rate = config.sample_rate().0;
    let format = config.sample_format();
    Ok((config.config(), format, channels, sample_rate))
}

/// Convert interleaved device samples to mono f32 at [`TARGET_SAMPLE_RATE`]
/// (average across channels + linear interpolation). Pure and unit-tested.
pub fn to_mono_16k(interleaved: &[f32], channels: u16, src_rate: u32) -> Vec<f32> {
    let channels = channels.max(1) as usize;
    if interleaved.is_empty() || src_rate == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / channels;
    if src_rate == TARGET_SAMPLE_RATE {
        return (0..frames)
            .map(|f| {
                let start = f * channels;
                interleaved[start..start + channels].iter().sum::<f32>() / channels as f32
            })
            .collect();
    }
    let out_frames = (frames as f64 * TARGET_SAMPLE_RATE as f64 / src_rate as f64).ceil() as usize;
    let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let mut out = Vec::with_capacity(out_frames);
    for i in 0..out_frames {
        let pos = i as f64 * ratio;
        let left = pos.floor() as usize;
        let frac = (pos - left as f64) as f32;
        let a = frame_mono(interleaved, channels, left.min(frames.saturating_sub(1)));
        let b = frame_mono(
            interleaved,
            channels,
            (left + 1).min(frames.saturating_sub(1)),
        );
        out.push(a + (b - a) * frac);
    }
    out
}

fn frame_mono(interleaved: &[f32], channels: usize, frame: usize) -> f32 {
    let start = frame * channels;
    if start + channels > interleaved.len() {
        return 0.0;
    }
    interleaved[start..start + channels].iter().sum::<f32>() / channels as f32
}

/// 16-bit PCM WAV (mono, [`TARGET_SAMPLE_RATE`]). Pure and unit-tested.
pub fn encode_wav(samples_16k: &[f32]) -> Vec<u8> {
    let data_bytes = (samples_16k.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&TARGET_SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(TARGET_SAMPLE_RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in samples_16k {
        let clamped = s.clamp(-1.0, 1.0);
        let pcm = (clamped * i16::MAX as f32).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

fn rms(mono_frame: &[f32]) -> f32 {
    if mono_frame.is_empty() {
        return 0.0;
    }
    let sum: f32 = mono_frame.iter().map(|s| s * s).sum();
    (sum / mono_frame.len() as f32).sqrt()
}

/// Record one clip. Blocks until EPD/deadline/control ends it; the input
/// stream is dropped (device released) before returning.
///
/// `on_level` receives one RMS value per ~50 ms frame (20 Hz) for UI waveforms.
pub fn record(
    request: &CaptureRequest,
    control_rx: Receiver<Control>,
    on_level: &dyn Fn(f32),
) -> Result<RecordedClip, String> {
    let device = resolve_device(request.device_id.as_deref())?;
    let (stream_config, format, channels, src_rate) = config_for(&device)?;

    let (tx, rx): (Sender<Vec<f32>>, Receiver<Vec<f32>>) = mpsc::channel();
    let error = Arc::new(Mutex::new(None::<String>));

    let channels_u = channels;
    let data_tx = tx.clone();
    let data_callback = move |data: &[f32], _info: &cpal::InputCallbackInfo| {
        // Downmix happens later (to_mono_16k); forward interleaved f32 as-is.
        let _ = data_tx.send(data.to_vec());
    };
    let error_cb = {
        let error = Arc::clone(&error);
        let tx = tx.clone();
        move |err: cpal::StreamError| {
            let mut slot = error.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(err.to_string());
            }
            drop(slot);
            // Wake the consumer so it notices the failure promptly.
            let _ = tx.send(Vec::new());
        }
    };

    let stream = build_stream(&device, &stream_config, format, data_callback, error_cb)?;
    stream
        .play()
        .map_err(|e| format!("Cannot start microphone stream: {e}"))?;

    let started = Instant::now();
    let deadline = Duration::from_secs(request.timeout_secs.max(1) as u64);
    let frame_samples = ((src_rate as f32) * EPD_FRAME_SECS) as usize * channels_u as usize;
    let mut epd = Epd::new(
        crate::voice::epd::DEFAULT_SILENCE_AFTER_SPEECH_SECS,
        EPD_FRAME_SECS,
    );
    let mut interleaved: Vec<f32> = Vec::new();
    let mut pending: Vec<f32> = Vec::new();
    let mut status = CaptureStatus::Ok;
    let mut stream_failed: Option<String> = None;

    loop {
        // Drain everything available, then handle one timeout tick.
        let mut got_data = false;
        let mut ended_by_epd = false;
        while let Ok(block) = rx.try_recv() {
            got_data = true;
            if !block.is_empty() {
                interleaved.extend_from_slice(&block);
                pending.extend_from_slice(&block);
                while pending.len() >= frame_samples {
                    let frame: Vec<f32> = pending.drain(..frame_samples).collect();
                    let mono: Vec<f32> = (0..frame_samples / channels_u as usize)
                        .map(|f| {
                            let start = f * channels_u as usize;
                            frame[start..start + channels_u as usize]
                                .iter()
                                .sum::<f32>()
                                / channels_u as f32
                        })
                        .collect();
                    let level = rms(&mono);
                    on_level(level);
                    if let Some(EpdEvent::SpeechEnded) = epd.push(level) {
                        if request.epd {
                            ended_by_epd = true;
                            break;
                        }
                    }
                }
            }
            if ended_by_epd {
                break;
            }
        }

        if ended_by_epd {
            status = CaptureStatus::Ok;
            break;
        }

        // Control signals.
        match control_rx.try_recv() {
            Ok(Control::Cancel) => {
                status = CaptureStatus::Cancelled;
                break;
            }
            Ok(Control::Finish) => {
                status = CaptureStatus::Ok;
                break;
            }
            Err(TryRecvError::Disconnected) => {
                status = CaptureStatus::Cancelled;
                break;
            }
            Err(_) => {}
        }

        // Stream failure.
        if let Some(message) = error.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            stream_failed = Some(message);
            break;
        }

        // Deadline.
        if started.elapsed() >= deadline {
            status = if epd.speech_started() {
                CaptureStatus::Ok
            } else {
                CaptureStatus::Timeout
            };
            break;
        }

        if !got_data {
            // Short sleep keeps CPU idle while the audio thread feeds us.
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    // Release the microphone before anything else (NFR-2).
    drop(stream);

    if let Some(message) = stream_failed {
        return Err(format!("Microphone stream failed: {message}"));
    }

    let duration_secs = interleaved.len() as f32 / (src_rate * channels_u as u32) as f32;
    let samples_16k = if status == CaptureStatus::Cancelled {
        Vec::new()
    } else {
        to_mono_16k(&interleaved, channels_u, src_rate)
    };
    Ok(RecordedClip {
        samples_16k,
        status,
        peak_level: epd.peak_level,
        speech_detected: epd.speech_started(),
        duration_secs,
    })
}

fn build_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    data_callback: impl Fn(&[f32], &cpal::InputCallbackInfo) + Send + 'static,
    error_callback: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, String> {
    // Each arm moves `data_callback`/`error_callback` exactly once (arms are
    // exclusive), converting any supported sample format to f32 at the
    // callback boundary.
    match format {
        SampleFormat::F32 => device
            .build_input_stream::<f32, _, _>(config, data_callback, error_callback, None)
            .map_err(|e| format!("Cannot open microphone stream: {e}")),
        SampleFormat::I16 => device
            .build_input_stream::<i16, _, _>(
                config,
                move |data: &[i16], info: &cpal::InputCallbackInfo| {
                    let converted: Vec<f32> =
                        data.iter().map(|s| *s as f32 / i16::MAX as f32).collect();
                    data_callback(&converted, info);
                },
                error_callback,
                None,
            )
            .map_err(|e| format!("Cannot open microphone stream: {e}")),
        other => Err(format!("Unsupported microphone sample format: {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_header_and_payload() {
        let samples = vec![0.0f32, 0.5, -0.5, 1.0, -1.0];
        let wav = encode_wav(&samples);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[12..16], b"fmt ");
        assert_eq!(u16::from_le_bytes(wav[20..22].try_into().unwrap()), 1); // PCM
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1); // mono
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().unwrap()),
            TARGET_SAMPLE_RATE
        );
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize,
            wav.len() - 44
        );
        // Sample 0 (0.0) → 0; sample 1 (0.5 * 32767 rounded) → 16384
        assert_eq!(i16::from_le_bytes(wav[44..46].try_into().unwrap()), 0);
        assert_eq!(i16::from_le_bytes(wav[46..48].try_into().unwrap()), 16384);
    }

    #[test]
    fn stereo_to_mono_averages_channels() {
        let interleaved = vec![1.0f32, -1.0, 0.5, 0.5];
        let mono = to_mono_16k(&interleaved, 2, TARGET_SAMPLE_RATE);
        assert_eq!(mono, vec![0.0, 0.5]);
    }

    #[test]
    fn resamples_48k_to_16k_keeping_duration() {
        // 1 second of 48 kHz mono silence → ~16k samples.
        let src = vec![0.1f32; 48_000];
        let out = to_mono_16k(&src, 1, 48_000);
        assert!((out.len() as i64 - 16_000).abs() <= 1, "len={}", out.len());
        // A constant signal stays constant through linear interpolation.
        assert!(out.iter().all(|s| (*s - 0.1).abs() < 1e-3));
    }

    #[test]
    fn empty_input_yields_empty_output() {
        assert!(to_mono_16k(&[], 2, 48_000).is_empty());
    }

    #[test]
    fn rms_of_silence_is_zero_and_tone_is_positive() {
        assert_eq!(rms(&[0.0; 100]), 0.0);
        let tone: Vec<f32> = (0..100).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        assert!(rms(&tone) > 0.3);
    }
}
