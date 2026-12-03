//! Host MediaAssist plugin (audio/image/video → text) under app data dir.
//!
//! Layout: `{base_data_dir}/harness-plugins/media-assist/v1/{manifest.json,run}`
//! Contract: https://github.com/fritzprix/libr-agent/issues/1926

mod deploy;
mod runner;
mod types;

pub use deploy::{deploy_files, load_status, plugin_dir};
pub use runner::run_plugin;
pub use types::{
    DeployFile, PluginManifest, PluginStatus, RunRequest, RunResponse, INTERFACE_VERSION,
    PLUGIN_RELATIVE_DIR,
};
