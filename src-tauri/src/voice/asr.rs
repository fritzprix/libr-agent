//! On-device ASR adapter over the `tinyasr` runtime (#3890 FR-2/FR-3).
//!
//! Loads an installed language pack (`model.tzf` + shared Silero VAD ONNX) and
//! transcribes finished 16 kHz mono recordings with the INT4 Zipformer
//! full-context pass. The loaded model is cached per pack path because parsing
//! the weights costs ~1 s; inference itself runs far faster than realtime on
//! CPU (NFR-1).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Last loaded pack (single entry: the app recognizes in one language at a
/// time, and packs are ~120 MiB in RAM).
static MODEL_CACHE: Mutex<Option<CachedModels>> = Mutex::new(None);

struct CachedModels {
    model_path: PathBuf,
    models: Arc<tinyasr::Models>,
}

/// Upper bound for inference threads (packs decode fast even at 2–4 threads;
/// more threads would steal CPU from the agent itself).
const MAX_ASR_THREADS: usize = 4;

/// Load (or reuse the cached) tinyasr models for an installed pack.
pub fn load_models(model_tzf: &Path, vad_onnx: &Path) -> Result<Arc<tinyasr::Models>, String> {
    let key = model_tzf.to_path_buf();
    {
        let cache = MODEL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = cache.as_ref() {
            if cached.model_path == key {
                return Ok(Arc::clone(&cached.models));
            }
        }
    }

    let started = Instant::now();
    let mut models = tinyasr::Models::load_file(model_tzf, vad_onnx)
        .map_err(|e| format!("speech model failed to load: {e}"))?;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
        .clamp(1, MAX_ASR_THREADS);
    models.set_threads(threads);
    log::info!(
        "voice: loaded TinyASR model {:?} ({} threads, {:.1}s)",
        model_tzf,
        threads,
        started.elapsed().as_secs_f32()
    );

    let arc = Arc::new(models);
    {
        let mut cache = MODEL_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        *cache = Some(CachedModels {
            model_path: key,
            models: Arc::clone(&arc),
        });
    }
    Ok(arc)
}

/// Transcribe a finished recording (mono f32 @ 16 kHz) in `lang`.
///
/// Words arrive piece by piece from the full-context pass; `join` words (Chinese
/// characters, Khmer syllables…) are concatenated without spaces.
pub fn transcribe(
    models: &tinyasr::Models,
    lang: &str,
    samples_16k: &[f32],
) -> Result<String, String> {
    if samples_16k.is_empty() {
        return Ok(String::new());
    }
    let started = Instant::now();
    let mut transcription = tinyasr::Transcription::new(models, lang, tinyasr::DEFAULT_BEAM)
        .map_err(|e| format!("speech recognition failed: {e}"))?;
    transcription.push(samples_16k);
    transcription.finish();
    let mut text = String::new();
    for chunk in transcription {
        for word in chunk {
            if !text.is_empty() && !word.join {
                text.push(' ');
            }
            let piece = word.text.trim();
            if !piece.is_empty() {
                text.push_str(piece);
            }
        }
    }
    let text = text.trim().to_string();
    log::info!(
        "voice: transcribed {:.1}s of '{lang}' audio in {:.2}s",
        samples_16k.len() as f32 / tinyasr::SAMPLE_RATE as f32,
        started.elapsed().as_secs_f32()
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sample_rate_matches_audio_target() {
        // The audio pipeline and tinyasr must agree on 16 kHz.
        assert_eq!(
            tinyasr::SAMPLE_RATE,
            crate::voice::audio::TARGET_SAMPLE_RATE
        );
    }
}
