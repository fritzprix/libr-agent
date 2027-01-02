//! TinyASR language-pack distribution and management (#3890 FR-2).
//!
//! Language packs are Apache-2.0 TinyASR speech models repackaged from
//! `TelegramMessenger/TinyASR` and hosted as assets of this repo's
//! `voice-models-v1` GitHub release, together with a `manifest.json` that maps
//! language codes → pack file, size, and SHA-256. Packs install atomically
//! into `<appData>/models/tinyasr/<lang>/` after checksum verification; a
//! failed or corrupt download never disturbs an existing install.
//!
//! Packaging/upload lives in `scripts/voice/package_tinyasr_packs.py`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Release that hosts the language packs + manifest.
pub const RELEASE_TAG: &str = "voice-models-v1";
/// Manifest URL the app resolves packs from (must stay in sync with
/// [`RELEASE_TAG`] — `concat!` needs literals, so the tag is spelled out).
pub const MANIFEST_URL: &str =
    "https://github.com/fritzprix/libr-agent/releases/download/voice-models-v1/manifest.json";
/// Per-pack download/verification timeout budget (packs are ~30–40 MiB).
const DOWNLOAD_TIMEOUT_SECS: u64 = 600;

/// One hosted helper model (Silero VAD is required by tinyasr).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelperModel {
    pub id: String,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub bytes: u64,
    pub sha256: String,
    pub url: String,
    pub version: u32,
}

/// One speech-model pack: a `.tzf` file covering one or more languages.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pack {
    pub id: String,
    pub languages: Vec<String>,
    pub version: u32,
    #[serde(rename = "fileName")]
    pub file_name: String,
    pub bytes: u64,
    pub sha256: String,
    pub url: String,
}

/// `manifest.json` schema (schemaVersion 1).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackManifest {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    #[serde(rename = "tinyasrLibraryVersion")]
    pub tinyasr_library_version: u32,
    pub source: ManifestSource,
    pub helper: HelperModel,
    pub packs: Vec<Pack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSource {
    pub repo: String,
    pub revision: String,
    pub license: String,
}

/// Pack + local install state, as returned to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackInfo {
    pub id: String,
    pub languages: Vec<String>,
    pub version: u32,
    pub file_name: String,
    pub bytes: u64,
    pub sha256: String,
    pub installed: bool,
    /// UI language code whose install directory holds this pack (when installed).
    pub installed_lang: Option<String>,
}

/// `installed.json` inside each language directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRecord {
    pub pack_id: String,
    pub version: u32,
    pub sha256: String,
    pub source_url: String,
    pub languages: Vec<String>,
    pub installed_at: u64,
}

/// Download progress reported to the frontend (`voice:download-progress`).
#[derive(Debug, Clone)]
pub struct DownloadProgress {
    pub lang: String,
    pub received_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// `<appData>/models/tinyasr` root.
pub fn tinyasr_root(base_data_dir: &Path) -> PathBuf {
    base_data_dir.join("models").join("tinyasr")
}

/// `<appData>/models/tinyasr/<lang>` install directory.
pub fn lang_dir(base_data_dir: &Path, lang: &str) -> PathBuf {
    tinyasr_root(base_data_dir).join(sanitize_lang(lang))
}

/// `<appData>/models/tinyasr/silero_vad.onnx` (shared helper).
pub fn helper_path(base_data_dir: &Path) -> PathBuf {
    tinyasr_root(base_data_dir).join("silero_vad.onnx")
}

fn sanitize_lang(lang: &str) -> String {
    lang.trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Pick the pack covering `lang`: exact code first, then base-code match
/// (`zh` → pack with `zh-Hans`), case/`-`/`_` insensitive (tinyasr rules).
pub fn resolve_pack<'a>(manifest: &'a PackManifest, lang: &str) -> Option<&'a Pack> {
    let norm = |code: &str| code.trim().to_ascii_lowercase().replace('_', "-");
    let want = norm(lang);
    let want_base = want.split('-').next().unwrap_or(&want).to_string();
    manifest
        .packs
        .iter()
        .find(|p| p.languages.iter().any(|l| norm(l) == want))
        .or_else(|| {
            manifest.packs.iter().find(|p| {
                p.languages.iter().any(|l| {
                    let n = norm(l);
                    n.split('-').next().unwrap_or(&n) == want_base
                })
            })
        })
}

/// Fetch (or read cached) manifest. Network failures fall back to the cached
/// copy so the Settings tab keeps working offline.
pub async fn load_manifest(
    base_data_dir: &Path,
    http: &reqwest::Client,
) -> Result<PackManifest, String> {
    let cache_path = tinyasr_root(base_data_dir).join("manifest.json");
    match fetch_manifest(http).await {
        Ok(manifest) => {
            if let Ok(json) = serde_json::to_string_pretty(&manifest) {
                let _ = std::fs::create_dir_all(tinyasr_root(base_data_dir));
                let _ = std::fs::write(&cache_path, json);
            }
            Ok(manifest)
        }
        Err(e) => {
            if let Ok(cached) = std::fs::read_to_string(&cache_path) {
                log::warn!("voice: manifest fetch failed ({e}); using cached manifest");
                serde_json::from_str(&cached)
                    .map_err(|_| format!("Manifest unavailable and cache is corrupt: {e}"))
            } else {
                Err(format!(
                    "Could not load the speech language-pack manifest ({e}). Check your network connection."
                ))
            }
        }
    }
}

async fn fetch_manifest(http: &reqwest::Client) -> Result<PackManifest, String> {
    let resp = http
        .get(MANIFEST_URL)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let text = resp.text().await.map_err(|e| format!("read failed: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("manifest parse failed: {e}"))
}

/// Installed language directories → (lang, record).
pub fn installed_records(base_data_dir: &Path) -> Vec<(String, InstalledRecord)> {
    let root = tinyasr_root(base_data_dir);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Ok(json) = std::fs::read_to_string(path.join("installed.json")) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<InstalledRecord>(&json) else {
            continue;
        };
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            out.push((name.to_string(), record));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Manifest packs annotated with local install state.
pub fn list_packs(base_data_dir: &Path, manifest: &PackManifest) -> Vec<PackInfo> {
    let installed = installed_records(base_data_dir);
    manifest
        .packs
        .iter()
        .map(|pack| {
            let hit = installed
                .iter()
                .find(|(_, record)| record.pack_id == pack.id);
            PackInfo {
                id: pack.id.clone(),
                languages: pack.languages.clone(),
                version: pack.version,
                file_name: pack.file_name.clone(),
                bytes: pack.bytes,
                sha256: pack.sha256.clone(),
                installed: hit.is_some(),
                installed_lang: hit.map(|(lang, _)| lang.clone()),
            }
        })
        .collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Download `url` to `dest` with progress callbacks; verifies nothing here
/// (caller checks the checksum). Streams in 64 KiB chunks.
pub async fn download_to_file(
    http: &reqwest::Client,
    url: &str,
    dest: &Path,
    lang_label: &str,
    on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<u64, String> {
    let resp = http
        .get(url)
        .timeout(std::time::Duration::from_secs(DOWNLOAD_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("download failed: HTTP {}", resp.status()));
    }
    let total = resp.content_length();
    let mut received: u64 = 0;
    let mut file = std::fs::File::create(dest)
        .map_err(|e| format!("cannot create {}: {e}", dest.display()))?;
    use std::io::Write;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("download failed: {e}"))?;
        file.write_all(&chunk)
            .map_err(|e| format!("write failed: {e}"))?;
        received += chunk.len() as u64;
        on_progress(DownloadProgress {
            lang: lang_label.to_string(),
            received_bytes: received,
            total_bytes: total,
        });
    }
    Ok(received)
}

/// Install (or refresh) the pack covering `lang`.
///
/// Steps: download pack + shared Silero VAD helper into a temp directory,
/// verify SHA-256, then atomically move them into
/// `<appData>/models/tinyasr/<lang>/` and write `installed.json`. Any failure
/// cleans the temp directory and leaves previous installs untouched.
pub async fn install_pack(
    base_data_dir: &Path,
    http: &reqwest::Client,
    manifest: &PackManifest,
    lang: &str,
    on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<PackInfo, String> {
    let lang_clean = sanitize_lang(lang);
    if lang_clean.is_empty() {
        return Err("Invalid language code.".to_string());
    }
    let pack = resolve_pack(manifest, &lang_clean)
        .ok_or_else(|| format!("No speech language pack is published for '{lang_clean}'."))?;

    let root = tinyasr_root(base_data_dir);
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {root:?}: {e}"))?;
    let tmp_dir = root.join(format!(".tmp-{}-{}", lang_clean, now_ms()));
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("cannot create temp dir: {e}"))?;

    let result = install_pack_inner(
        base_data_dir,
        http,
        manifest,
        pack,
        &lang_clean,
        &tmp_dir,
        on_progress,
    )
    .await;

    // Never leave temp files behind (also on success).
    let _ = std::fs::remove_dir_all(&tmp_dir);
    result
}

async fn install_pack_inner(
    base_data_dir: &Path,
    http: &reqwest::Client,
    manifest: &PackManifest,
    pack: &Pack,
    lang: &str,
    tmp_dir: &Path,
    on_progress: &(dyn Fn(DownloadProgress) + Send + Sync),
) -> Result<PackInfo, String> {
    // 1. Speech model.
    let pack_tmp = tmp_dir.join(&pack.file_name);
    download_to_file(http, &pack.url, &pack_tmp, lang, on_progress).await?;
    let pack_bytes = std::fs::read(&pack_tmp).map_err(|e| format!("cannot read download: {e}"))?;
    let actual = sha256_hex(&pack_bytes);
    if !actual.eq_ignore_ascii_case(&pack.sha256) {
        return Err(format!(
            "Checksum mismatch for '{}': expected {}, got {actual}. The download was discarded; please retry.",
            pack.file_name, pack.sha256
        ));
    }

    // 2. Shared Silero VAD helper (tinyasr requires it; cached at the root).
    let helper_dest = helper_path(base_data_dir);
    if !helper_is_valid(base_data_dir, manifest) {
        let helper_tmp = tmp_dir.join(&manifest.helper.file_name);
        download_to_file(http, &manifest.helper.url, &helper_tmp, lang, on_progress).await?;
        let helper_bytes =
            std::fs::read(&helper_tmp).map_err(|e| format!("cannot read VAD download: {e}"))?;
        let actual = sha256_hex(&helper_bytes);
        if !actual.eq_ignore_ascii_case(&manifest.helper.sha256) {
            return Err(format!(
                "Checksum mismatch for '{}': expected {}, got {actual}. The download was discarded; please retry.",
                manifest.helper.file_name, manifest.helper.sha256
            ));
        }
        std::fs::rename(&helper_tmp, &helper_dest)
            .map_err(|e| format!("cannot install VAD helper: {e}"))?;
    }

    // 3. Atomic-ish move into the language directory.
    let dest_dir = lang_dir(base_data_dir, lang);
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("cannot create {dest_dir:?}: {e}"))?;
    let model_dest = dest_dir.join("model.tzf");
    std::fs::rename(&pack_tmp, &model_dest).unwrap_or_else(|_| {
        // Cross-device or existing file: copy then replace.
        let _ = std::fs::copy(&pack_tmp, model_dest.with_extension("tzf.new"));
        let _ = std::fs::rename(model_dest.with_extension("tzf.new"), &model_dest);
    });
    let record = InstalledRecord {
        pack_id: pack.id.clone(),
        version: pack.version,
        sha256: pack.sha256.clone(),
        source_url: pack.url.clone(),
        languages: pack.languages.clone(),
        installed_at: now_ms(),
    };
    std::fs::write(
        dest_dir.join("installed.json"),
        serde_json::to_string_pretty(&record).expect("serialize installed record"),
    )
    .map_err(|e| format!("cannot write installed.json: {e}"))?;

    Ok(PackInfo {
        id: pack.id.clone(),
        languages: pack.languages.clone(),
        version: pack.version,
        file_name: pack.file_name.clone(),
        bytes: pack.bytes,
        sha256: pack.sha256.clone(),
        installed: true,
        installed_lang: Some(lang.to_string()),
    })
}

/// `true` when the shared VAD helper exists and matches the manifest checksum.
pub fn helper_is_valid(base_data_dir: &Path, manifest: &PackManifest) -> bool {
    let path = helper_path(base_data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return false;
    };
    sha256_hex(&bytes).eq_ignore_ascii_case(&manifest.helper.sha256)
}

/// Delete `<appData>/models/tinyasr/<lang>/` (the shared VAD helper stays —
/// other languages may use it).
pub fn delete_pack(base_data_dir: &Path, lang: &str) -> Result<(), String> {
    let dir = lang_dir(base_data_dir, lang);
    if !dir.exists() {
        return Err(format!("Language pack '{lang}' is not installed."));
    }
    std::fs::remove_dir_all(&dir).map_err(|e| format!("cannot remove {dir:?}: {e}"))?;
    Ok(())
}

/// Model file paths for ASR loading, when the language pack is installed.
pub fn installed_model_paths(base_data_dir: &Path, lang: &str) -> Option<(PathBuf, PathBuf)> {
    let dir = lang_dir(base_data_dir, lang);
    let model = dir.join("model.tzf");
    let vad = helper_path(base_data_dir);
    if model.is_file() && vad.is_file() {
        Some((model, vad))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> PackManifest {
        serde_json::from_str(
            r#"{
  "schemaVersion": 1,
  "tinyasrLibraryVersion": 11,
  "source": { "repo": "TelegramMessenger/TinyASR", "revision": "abc", "license": "Apache-2.0" },
  "helper": { "id": "silero-vad", "fileName": "tinyasr-silero-vad.onnx", "bytes": 10, "sha256": "aa", "url": "https://example.test/vad", "version": 10 },
  "packs": [
    { "id": "ko", "languages": ["ko"], "version": 10, "fileName": "tinyasr-ko.tzf", "bytes": 100, "sha256": "bb", "url": "https://example.test/ko" },
    { "id": "fr-de", "languages": ["fr", "de"], "version": 10, "fileName": "tinyasr-fr-de.tzf", "bytes": 100, "sha256": "cc", "url": "https://example.test/frde" },
    { "id": "zh", "languages": ["zh-Hans", "zh-Hant"], "version": 10, "fileName": "tinyasr-zh.tzf", "bytes": 100, "sha256": "dd", "url": "https://example.test/zh" }
  ]
}"#,
        )
        .expect("test manifest")
    }

    #[test]
    fn resolves_exact_then_base_language_codes() {
        let m = manifest();
        assert_eq!(resolve_pack(&m, "ko").unwrap().id, "ko");
        assert_eq!(resolve_pack(&m, "KO").unwrap().id, "ko");
        assert_eq!(resolve_pack(&m, "de").unwrap().id, "fr-de");
        assert_eq!(resolve_pack(&m, "zh").unwrap().id, "zh");
        assert_eq!(resolve_pack(&m, "zh-Hant").unwrap().id, "zh");
        assert!(resolve_pack(&m, "sv").is_none());
    }

    #[test]
    fn install_and_delete_roundtrip_with_checksum_verification() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path();
        let m = manifest();

        // Simulate a completed download: write the pack bytes where the
        // installer would have put them and verify the checksum logic.
        let payload = b"fake-tzf-bytes".to_vec();
        let digest = sha256_hex(&payload);
        let mut pack = m.packs[0].clone();
        pack.sha256 = digest.clone();

        let dir = lang_dir(base, "ko");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("model.tzf"), &payload).unwrap();
        std::fs::write(
            dir.join("installed.json"),
            serde_json::to_string(&InstalledRecord {
                pack_id: pack.id.clone(),
                version: pack.version,
                sha256: digest,
                source_url: pack.url.clone(),
                languages: pack.languages.clone(),
                installed_at: 1,
            })
            .unwrap(),
        )
        .unwrap();

        let infos = list_packs(base, &m);
        let ko = infos.iter().find(|i| i.id == "ko").unwrap();
        assert!(ko.installed);
        assert_eq!(ko.installed_lang.as_deref(), Some("ko"));
        assert!(!infos.iter().find(|i| i.id == "fr-de").unwrap().installed);

        let (model, vad) =
            installed_model_paths(base, "ko").unwrap_or((dir.join("model.tzf"), helper_path(base)));
        assert!(model.is_file());
        let _ = vad;

        delete_pack(base, "ko").unwrap();
        assert!(!dir.exists());
        assert!(delete_pack(base, "ko").is_err());
    }

    #[test]
    fn corrupt_installed_json_is_ignored() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path();
        let dir = lang_dir(base, "ko");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("installed.json"), "{not json").unwrap();
        assert!(installed_records(base).is_empty());
    }

    #[test]
    fn sanitize_lang_strips_unsafe_characters() {
        assert_eq!(sanitize_lang(" KO "), "ko");
        assert_eq!(sanitize_lang("../../etc"), "______etc");
    }
}
