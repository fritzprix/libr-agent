use anyhow::{anyhow, Result};
use fastembed::{EmbeddingModel, InitOptions, TextEmbedding};
use once_cell::sync::OnceCell;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const INIT_ATTEMPTS: u32 = 3;
const INIT_RETRY_DELAY: Duration = Duration::from_millis(400);
const EMBED_INTRA_THREADS: usize = 2;

static EMBEDDING_MODEL: OnceCell<Mutex<TextEmbedding>> = OnceCell::new();
static EMBEDDING_RUNTIME: OnceLock<EmbeddingRuntime> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct EmbeddingRuntime {
    pub model_name: &'static str,
    pub cache_dir: PathBuf,
    pub provider_strategy: &'static str,
    pub show_download_progress: bool,
}

pub fn runtime_details() -> &'static EmbeddingRuntime {
    EMBEDDING_RUNTIME.get_or_init(|| EmbeddingRuntime {
        model_name: "AllMiniLML6V2",
        cache_dir: default_cache_dir(),
        provider_strategy: if cfg!(target_os = "windows") {
            "ONNX Runtime default provider selection (DirectML is not forced; intra_threads=2)"
        } else {
            "ONNX Runtime default provider selection (intra_threads=2)"
        },
        show_download_progress: true,
    })
}

pub fn runtime_summary() -> String {
    let runtime = runtime_details();
    format!(
        "Embedding model {} using {}. Cache directory: {}",
        runtime.model_name,
        runtime.provider_strategy,
        runtime.cache_dir.display()
    )
}

/// Get or initialize the embedding model.
/// We use a Mutex because fastembed's TextEmbedding requires mutability for some operations,
/// or just to be safe across threads. Actually TextEmbedding in fastembed is thread-safe (Send + Sync).
pub fn get_embedding_model() -> Result<&'static Mutex<TextEmbedding>> {
    EMBEDDING_MODEL.get_or_try_init(|| -> Result<Mutex<TextEmbedding>> {
        let runtime = runtime_details();
        ensure_cache_dir(&runtime.cache_dir)?;

        log::info!(
            "Initializing fastembed model ({}) with cache dir {} and provider strategy: {}",
            runtime.model_name,
            runtime.cache_dir.display(),
            runtime.provider_strategy
        );
        let model = init_text_embedding(runtime)?;
        Ok(Mutex::new(model))
    })
}

fn retry_init<T, F>(attempts: u32, delay: Duration, mut init_fn: F) -> Result<T>
where
    F: FnMut() -> Result<T>,
{
    let mut last_error: Option<anyhow::Error> = None;
    for attempt in 1..=attempts {
        match init_fn() {
            Ok(value) => return Ok(value),
            Err(error) => {
                log::warn!("fastembed init attempt {attempt}/{attempts} failed: {error}");
                last_error = Some(error);
                if attempt < attempts {
                    thread::sleep(delay);
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("fastembed init failed")))
}

fn init_text_embedding(runtime: &EmbeddingRuntime) -> Result<TextEmbedding> {
    retry_init(INIT_ATTEMPTS, INIT_RETRY_DELAY, || {
        TextEmbedding::try_new(
            InitOptions::new(EmbeddingModel::AllMiniLML6V2)
                .with_cache_dir(runtime.cache_dir.clone())
                .with_show_download_progress(runtime.show_download_progress)
                .with_intra_threads(EMBED_INTRA_THREADS),
        )
        .map_err(|error| anyhow!("{error}"))
    })
}

/// Generate an embedding for a single text chunk on a blocking thread pool.
///
/// ONNX / fastembed inference is CPU-bound and holds a sync mutex; run it off
/// the Tokio worker so other async I/O in the session is not stalled.
pub async fn generate_embedding(text: &str) -> Result<Vec<f32>> {
    let text = text.to_owned();
    tokio::task::spawn_blocking(move || generate_embedding_blocking(&text))
        .await
        .map_err(|error| anyhow!("Embedding task join error: {}", error))?
}

fn generate_embedding_blocking(text: &str) -> Result<Vec<f32>> {
    let model_mutex = get_embedding_model()?;
    let mut model = model_mutex
        .lock()
        .map_err(|_| anyhow!("Embedding model mutex was poisoned"))?;

    // generate expects a vector of strings
    let embeddings = model.embed(vec![text], None)?;

    if let Some(first) = embeddings.into_iter().next() {
        Ok(first)
    } else {
        Err(anyhow!("No embedding generated"))
    }
}

fn default_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("libragent")
        .join("fastembed")
}

fn ensure_cache_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|error| {
        anyhow!(
            "Failed to create embedding cache dir {}: {}",
            path.display(),
            error
        )
    })
}

#[cfg(test)]
mod tests {
    use super::{retry_init, runtime_details, INIT_ATTEMPTS};
    use anyhow::anyhow;
    use std::time::Duration;

    #[test]
    fn init_caps_onnx_threads() {
        assert!(INIT_ATTEMPTS >= 2);
        let runtime = runtime_details();
        assert!(
            runtime.provider_strategy.contains("intra_threads=2"),
            "{}",
            runtime.provider_strategy
        );
    }

    #[test]
    fn retry_init_succeeds_after_transient_failure() {
        let mut calls = 0u32;
        let result = retry_init(3, Duration::ZERO, || {
            calls += 1;
            if calls < 2 {
                Err(anyhow!("transient"))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(result.expect("retry should succeed"), 2);
        assert_eq!(calls, 2);
    }

    #[test]
    fn retry_init_returns_last_error_when_attempts_exhausted() {
        let mut calls = 0u32;
        let result: Result<(), _> = retry_init(3, Duration::ZERO, || {
            calls += 1;
            Err(anyhow!("fail-{calls}"))
        });
        assert_eq!(calls, 3);
        assert_eq!(
            result
                .expect_err("exhausted retries should return last error")
                .to_string(),
            "fail-3"
        );
    }
}
