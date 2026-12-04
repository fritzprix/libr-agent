use super::types::{
    DeployFile, PluginManifest, PluginStatus, DEFAULT_TIMEOUT_MS, INTERFACE_VERSION,
    MAX_DEPLOY_FILE_BYTES, MAX_TIMEOUT_MS, PLUGIN_RELATIVE_DIR,
};
use std::path::{Component, Path, PathBuf};

pub fn plugin_dir(base_data_dir: &Path) -> PathBuf {
    base_data_dir.join(PLUGIN_RELATIVE_DIR)
}

pub fn load_status(base_data_dir: &Path) -> PluginStatus {
    let dir = plugin_dir(base_data_dir);
    let path = dir.display().to_string();
    let manifest_path = dir.join("manifest.json");

    if !manifest_path.is_file() || resolve_run_executable(&dir).is_none() {
        return PluginStatus {
            installed: false,
            path,
            modalities: vec![],
            timeout_ms: DEFAULT_TIMEOUT_MS,
            error: None,
        };
    }

    match std::fs::read_to_string(&manifest_path)
        .map_err(|e| e.to_string())
        .and_then(|raw| serde_json::from_str::<PluginManifest>(&raw).map_err(|e| e.to_string()))
    {
        Ok(manifest) if manifest.interface_version == INTERFACE_VERSION => PluginStatus {
            installed: true,
            path,
            modalities: manifest.modalities,
            timeout_ms: manifest.timeout_ms.clamp(1_000, MAX_TIMEOUT_MS),
            error: None,
        },
        Ok(manifest) => PluginStatus {
            installed: false,
            path,
            modalities: vec![],
            timeout_ms: DEFAULT_TIMEOUT_MS,
            error: Some(format!(
                "unsupported interfaceVersion {} (want {INTERFACE_VERSION})",
                manifest.interface_version
            )),
        },
        Err(error) => PluginStatus {
            installed: false,
            path,
            modalities: vec![],
            timeout_ms: DEFAULT_TIMEOUT_MS,
            error: Some(error),
        },
    }
}

fn validate_deploy_relative_path(relative: &str) -> Result<PathBuf, String> {
    let trimmed = relative.trim().replace('\\', "/");
    if trimmed.is_empty() {
        return Err("deploy file path is empty".to_string());
    }
    if trimmed.ends_with('/') {
        return Err(format!(
            "deploy path must be a file, not a directory: {trimmed}"
        ));
    }
    if trimmed.starts_with('/') || trimmed.contains(':') {
        return Err(format!("deploy path must be relative: {trimmed}"));
    }
    let path = Path::new(&trimmed);
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let name = name.to_string_lossy();
                if name == ".." || name == "." {
                    return Err(format!("invalid path component in {trimmed}"));
                }
                if is_windows_reserved_device_name(&name) {
                    return Err(format!(
                        "deploy path uses a reserved Windows device name: {trimmed}"
                    ));
                }
            }
            _ => return Err(format!("invalid path component in {trimmed}")),
        }
    }
    let allowed = matches!(
        trimmed.as_str(),
        "manifest.json" | "run" | "run.exe" | "run.cmd" | "run.bat" | "run.py" | "README.md"
    ) || (trimmed.starts_with("fixtures/")
        && trimmed.len() > "fixtures/".len()
        && !trimmed[("fixtures/".len())..].contains('/'));
    if !allowed {
        return Err(format!(
            "deploy path '{trimmed}' not allowed (only manifest.json, run[, .exe/.cmd/.bat/.py], README.md, fixtures/<file>)"
        ));
    }
    Ok(PathBuf::from(trimmed))
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn is_run_entry(rel: &Path) -> bool {
    matches!(
        rel.to_string_lossy().as_ref(),
        "run" | "run.exe" | "run.cmd" | "run.bat"
    )
}

/// Resolve the plugin executable. On Windows prefer `run.exe` / `run.cmd` / `run.bat`.
pub(super) fn resolve_run_executable(dir: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        // Extensionless `run` is not a valid Win32 application (os error 193).
        for name in ["run.exe", "run.cmd", "run.bat"] {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        let candidate = dir.join("run");
        if candidate.is_file() {
            Some(candidate)
        } else {
            None
        }
    }
}

pub fn deploy_files(base_data_dir: &Path, files: &[DeployFile]) -> Result<PluginStatus, String> {
    if files.is_empty() {
        return Err("deploy requires at least one file".to_string());
    }

    let mut has_manifest = false;
    let mut has_run = false;
    let mut prepared: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    for file in files {
        let rel = validate_deploy_relative_path(&file.path)?;
        let bytes = if file.base64 {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(file.content.trim())
                .map_err(|e| format!("invalid base64 for {}: {e}", file.path))?
        } else {
            file.content.as_bytes().to_vec()
        };
        if bytes.len() > MAX_DEPLOY_FILE_BYTES {
            return Err(format!(
                "file {} exceeds max size {} bytes",
                file.path, MAX_DEPLOY_FILE_BYTES
            ));
        }
        if rel == Path::new("manifest.json") {
            has_manifest = true;
            let manifest: PluginManifest = serde_json::from_slice(&bytes)
                .map_err(|e| format!("invalid manifest.json: {e}"))?;
            if manifest.interface_version != INTERFACE_VERSION {
                return Err(format!(
                    "manifest interfaceVersion must be {INTERFACE_VERSION}"
                ));
            }
        }
        if is_run_entry(&rel) {
            has_run = true;
        }
        prepared.push((rel, bytes));
    }

    if !has_manifest || !has_run {
        return Err(
            "deploy must include manifest.json and run (or run.exe/run.cmd/run.bat on Windows; optional run.py helper)"
                .to_string(),
        );
    }

    let dest = plugin_dir(base_data_dir);
    if dest.exists() {
        std::fs::remove_dir_all(&dest)
            .map_err(|e| format!("failed to clear existing plugin dir: {e}"))?;
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("failed to create plugin dir: {e}"))?;

    for (rel, bytes) in prepared {
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        std::fs::write(&target, &bytes)
            .map_err(|e| format!("failed to write {}: {e}", target.display()))?;
        if is_run_entry(&rel) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(&target)
                    .map_err(|e| format!("stat run: {e}"))?
                    .permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&target, perms).map_err(|e| format!("chmod run: {e}"))?;
            }
        }
    }

    let status = load_status(base_data_dir);
    if !status.installed {
        return Err(status
            .error
            .unwrap_or_else(|| "plugin deployed but status check failed".to_string()));
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deploy_allows_run_py_helper() {
        assert!(validate_deploy_relative_path("run.py").is_ok());
    }

    #[test]
    fn deploy_rejects_trailing_slash_and_nested_fixtures() {
        assert!(validate_deploy_relative_path("fixtures/").is_err());
        assert!(validate_deploy_relative_path("fixtures/a/b.bin").is_err());
        assert!(validate_deploy_relative_path("fixtures/sample.wav").is_ok());
    }

    #[test]
    fn deploy_rejects_windows_reserved_device_names() {
        assert!(validate_deploy_relative_path("NUL").is_err());
        assert!(validate_deploy_relative_path("con.txt").is_err());
    }

    #[test]
    fn deploy_rejects_path_traversal() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = deploy_files(
            tmp.path(),
            &[DeployFile {
                path: "../evil".into(),
                content: "x".into(),
                base64: false,
            }],
        );
        assert!(err.is_err(), "parent path must be rejected");
    }

    #[test]
    fn deploy_rejects_disallowed_relative_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let err = deploy_files(
            tmp.path(),
            &[
                DeployFile {
                    path: "manifest.json".into(),
                    content: serde_json::json!({
                        "interfaceVersion": 1,
                        "name": "x",
                        "modalities": ["audio"]
                    })
                    .to_string(),
                    base64: false,
                },
                DeployFile {
                    path: "lib/helper.py".into(),
                    content: "print(1)\n".into(),
                    base64: false,
                },
            ],
        );
        assert!(err.is_err(), "lib/helper.py must be rejected");
    }

    #[test]
    fn deploy_and_status_roundtrip() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path();
        let manifest = serde_json::json!({
            "interfaceVersion": 1,
            "name": "test-assist",
            "timeoutMs": 5000,
            "modalities": ["audio", "image", "video"]
        })
        .to_string();
        let run = if cfg!(windows) {
            "@echo off\r\necho {\"ok\":true,\"text\":\"hi\",\"modality\":\"audio\"}\r\n"
        } else {
            "#!/bin/sh\necho '{\"ok\":true,\"text\":\"hi\",\"modality\":\"audio\"}'\n"
        };
        let run_name = if cfg!(windows) { "run.cmd" } else { "run" };
        let status = deploy_files(
            base,
            &[
                DeployFile {
                    path: "manifest.json".into(),
                    content: manifest,
                    base64: false,
                },
                DeployFile {
                    path: run_name.into(),
                    content: run.into(),
                    base64: false,
                },
            ],
        )
        .expect("deploy");
        assert!(status.installed);
        assert!(plugin_dir(base).join(run_name).is_file());
        assert_eq!(load_status(base).modalities.len(), 3);
    }
}
