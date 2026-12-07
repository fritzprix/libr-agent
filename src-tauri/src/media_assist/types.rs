use serde::{Deserialize, Serialize};

pub const INTERFACE_VERSION: u32 = 1;
pub const PLUGIN_RELATIVE_DIR: &str = "harness-plugins/media-assist/v1";
pub(super) const DEFAULT_TIMEOUT_MS: u64 = 120_000;
pub(super) const MAX_TIMEOUT_MS: u64 = 300_000;
pub(super) const MAX_OUTPUT_CHARS: usize = 8_000;
pub(super) const MAX_DEPLOY_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Cap decoded base64 media materialization (aligned with media tool limits).
pub(super) const MAX_INPUT_BYTES: usize = 20 * 1024 * 1024;
/// Cap plugin stderr buffered into memory.
pub(super) const MAX_PLUGIN_STDERR_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub interface_version: u32,
    pub name: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default)]
    pub modalities: Vec<String>,
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginStatus {
    pub installed: bool,
    pub path: String,
    pub modalities: Vec<String>,
    pub timeout_ms: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub modality: String,
    pub mime_type: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub data_base64: Option<String>,
    #[serde(default)]
    pub max_output_chars: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResponse {
    pub ok: bool,
    #[serde(default)]
    pub modality: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeployFile {
    pub path: String,
    pub content: String,
    /// When true, content is base64-encoded bytes (for binary run helpers).
    #[serde(default)]
    pub base64: bool,
}
