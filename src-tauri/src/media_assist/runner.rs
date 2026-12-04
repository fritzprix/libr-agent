use super::deploy::{load_status, plugin_dir, resolve_run_executable};
use super::types::{
    RunRequest, RunResponse, INTERFACE_VERSION, MAX_INPUT_BYTES, MAX_OUTPUT_CHARS,
    MAX_PLUGIN_STDERR_BYTES,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

fn spawn_plugin_command(run_path: &Path, dir: &Path) -> Result<tokio::process::Child, String> {
    let extension = run_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut command = if extension == "cmd" || extension == "bat" {
        let mut cmd = Command::new("cmd");
        cmd.arg("/C").arg(run_path);
        cmd
    } else {
        Command::new(run_path)
    };

    crate::utils::env::apply_isolated_env_async(&mut command);

    command
        .current_dir(dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("failed to spawn plugin run: {e}"))
}

/// Media path passed to the plugin. Ephemeral paths (from dataBase64) are deleted on drop.
struct MaterializedInput {
    path: PathBuf,
    ephemeral: bool,
}

impl MaterializedInput {
    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for MaterializedInput {
    fn drop(&mut self) {
        if self.ephemeral {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn materialize_input_path(
    plugin_root: &Path,
    request: &RunRequest,
) -> Result<MaterializedInput, String> {
    if let Some(path) = request
        .path
        .as_ref()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
    {
        let path = if path.starts_with("file:") {
            let url = url::Url::parse(path).map_err(|e| format!("invalid file URL: {e}"))?;
            url.to_file_path()
                .map_err(|_| format!("file URL is not a local path: {path}"))?
        } else {
            PathBuf::from(path)
        };
        if path.is_file() {
            return Ok(MaterializedInput {
                path,
                ephemeral: false,
            });
        }
        // Container paths (e.g. /app/…) are not visible on the host. Fall through
        // to dataBase64 when the caller also provided inline bytes.
        let has_base64 = request
            .data_base64
            .as_ref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_base64 {
            return Err(format!("media path not found: {}", path.display()));
        }
    }

    let data = request
        .data_base64
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "run requires path or dataBase64".to_string())?;

    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| format!("invalid dataBase64: {e}"))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!(
            "dataBase64 exceeds max size {MAX_INPUT_BYTES} bytes"
        ));
    }

    let tmp_dir = plugin_root.join(".tmp");
    std::fs::create_dir_all(&tmp_dir).map_err(|e| format!("tmp dir: {e}"))?;
    let ext = mime_extension(&request.mime_type);
    let tmp_path = tmp_dir.join(format!(
        "input-{}-{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4(),
        ext
    ));
    tokio::fs::write(&tmp_path, &bytes)
        .await
        .map_err(|e| format!("write temp media: {e}"))?;
    Ok(MaterializedInput {
        path: tmp_path,
        ephemeral: true,
    })
}

fn mime_extension(mime: &str) -> &'static str {
    match mime.to_lowercase().as_str() {
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/ogg" => "ogg",
        "audio/flac" => "flac",
        "audio/mp4" | "audio/m4a" => "m4a",
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => "bin",
    }
}

pub async fn run_plugin(base_data_dir: &Path, request: RunRequest) -> Result<RunResponse, String> {
    let status = load_status(base_data_dir);
    if !status.installed {
        return Ok(RunResponse {
            ok: false,
            modality: Some(request.modality),
            text: None,
            error: Some("plugin_not_installed".to_string()),
            message: Some(
                status
                    .error
                    .unwrap_or_else(|| "MediaAssist plugin not installed".to_string()),
            ),
            notes: None,
        });
    }

    let modality = request.modality.trim().to_lowercase();
    if !matches!(modality.as_str(), "audio" | "image" | "video") {
        return Err(format!("unsupported modality '{modality}'"));
    }

    if !status.modalities.is_empty() {
        let allowed: HashSet<String> = status
            .modalities
            .iter()
            .map(|m| m.trim().to_lowercase())
            .collect();
        if !allowed.contains(&modality) {
            return Ok(RunResponse {
                ok: false,
                modality: Some(modality.clone()),
                text: None,
                error: Some("unsupported_modality".to_string()),
                message: Some(format!(
                    "plugin modalities {:?} do not include {modality}",
                    status.modalities
                )),
                notes: None,
            });
        }
    }

    let dir = plugin_dir(base_data_dir);
    let run_path = resolve_run_executable(&dir).ok_or_else(|| {
        "plugin run executable missing (expected run, or run.exe/run.cmd/run.bat on Windows)"
            .to_string()
    })?;
    // Hold MaterializedInput until function returns so ephemeral base64 temps are cleaned up.
    let media_input = materialize_input_path(&dir, &request).await?;

    let max_chars = request
        .max_output_chars
        .unwrap_or(MAX_OUTPUT_CHARS)
        .clamp(256, MAX_OUTPUT_CHARS);

    let stdin_payload = serde_json::json!({
        "interfaceVersion": INTERFACE_VERSION,
        "modality": modality,
        "mimeType": request.mime_type,
        "path": media_input.path().display().to_string(),
        "maxOutputChars": max_chars,
    });

    let mut child = spawn_plugin_command(&run_path, &dir)?;

    if let Some(mut stdin) = child.stdin.take() {
        let bytes = serde_json::to_vec(&stdin_payload).map_err(|e| e.to_string())?;
        stdin
            .write_all(&bytes)
            .await
            .map_err(|e| format!("plugin stdin write failed: {e}"))?;
        stdin
            .shutdown()
            .await
            .map_err(|e| format!("plugin stdin close failed: {e}"))?;
    }

    let mut stdout_reader = child
        .stdout
        .take()
        .ok_or_else(|| "plugin stdout pipe missing".to_string())?;
    let mut stderr_reader = child
        .stderr
        .take()
        .ok_or_else(|| "plugin stderr pipe missing".to_string())?;

    // Bound buffered output so a runaway plugin cannot exhaust host memory.
    let stdout_cap = max_chars
        .saturating_mul(4)
        .saturating_add(64 * 1024)
        .max(64 * 1024);
    let stderr_cap = MAX_PLUGIN_STDERR_BYTES;

    let timeout = Duration::from_millis(status.timeout_ms);
    let (status_code, stdout_bytes, stderr_bytes) = tokio::time::timeout(timeout, async {
        let mut stdout_buf = Vec::new();
        let mut stderr_buf = Vec::new();
        let mut stdout_limited = (&mut stdout_reader).take(stdout_cap as u64);
        let mut stderr_limited = (&mut stderr_reader).take(stderr_cap as u64);
        let read_both = async {
            tokio::try_join!(
                stdout_limited.read_to_end(&mut stdout_buf),
                stderr_limited.read_to_end(&mut stderr_buf),
            )
            .map_err(|e| format!("plugin output read failed: {e}"))?;
            Ok::<_, String>((stdout_buf, stderr_buf))
        };
        let (buffers, exit_status) = tokio::try_join!(read_both, async {
            child
                .wait()
                .await
                .map_err(|e| format!("plugin wait failed: {e}"))
        })?;
        Ok::<_, String>((exit_status, buffers.0, buffers.1))
    })
    .await
    .map_err(|_| format!("plugin timed out after {}ms", status.timeout_ms))??;

    let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if !status_code.success() {
        return Ok(RunResponse {
            ok: false,
            modality: Some(modality),
            text: None,
            error: Some("exec_failed".to_string()),
            message: Some(if stderr.is_empty() {
                format!("plugin exited with {status_code}")
            } else {
                stderr.chars().take(2000).collect()
            }),
            notes: None,
        });
    }

    let mut parsed: RunResponse = serde_json::from_str(&stdout).map_err(|e| {
        format!(
            "plugin stdout is not valid RunResponse JSON: {e}; stdout={}",
            stdout.chars().take(500).collect::<String>()
        )
    })?;

    if let Some(text) = parsed.text.as_mut() {
        if text.chars().count() > max_chars {
            *text = text.chars().take(max_chars).collect();
        }
    }

    if parsed.ok
        && parsed
            .text
            .as_ref()
            .map(|t| t.trim().is_empty())
            .unwrap_or(true)
    {
        parsed.ok = false;
        parsed.error = Some("empty_text".to_string());
        parsed.message = Some("plugin returned ok without text".to_string());
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::super::deploy::deploy_files;
    use super::super::types::DeployFile;
    use super::*;
    use base64::Engine;

    #[tokio::test]
    async fn run_plugin_cleans_ephemeral_base64_tmp() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let base = tmp.path();
        let run = if cfg!(windows) {
            "@echo off\r\necho {\"ok\":true,\"text\":\"from-base64\",\"modality\":\"audio\"}\r\n"
        } else {
            "#!/bin/sh\necho '{\"ok\":true,\"text\":\"from-base64\",\"modality\":\"audio\"}'\n"
        };
        let run_name = if cfg!(windows) { "run.cmd" } else { "run" };
        deploy_files(
            base,
            &[
                DeployFile {
                    path: "manifest.json".into(),
                    content: serde_json::json!({
                        "interfaceVersion": 1,
                        "name": "tmp-cleanup",
                        "timeoutMs": 10000,
                        "modalities": ["audio"]
                    })
                    .to_string(),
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

        let response = run_plugin(
            base,
            RunRequest {
                modality: "audio".into(),
                mime_type: "audio/wav".into(),
                path: None,
                data_base64: Some(base64::engine::general_purpose::STANDARD.encode(b"RIFF")),
                max_output_chars: None,
            },
        )
        .await
        .expect("run_plugin");

        assert!(response.ok, "plugin should succeed: {response:?}");
        let tmp_dir = plugin_dir(base).join(".tmp");
        if tmp_dir.is_dir() {
            let leftovers: Vec<_> = std::fs::read_dir(&tmp_dir)
                .expect("read .tmp")
                .filter_map(|e| e.ok())
                .collect();
            assert!(
                leftovers.is_empty(),
                "ephemeral base64 inputs must be removed; found {leftovers:?}"
            );
        }
    }

    #[tokio::test]
    async fn materialize_falls_back_to_base64_when_host_path_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let input = materialize_input_path(
            tmp.path(),
            &RunRequest {
                modality: "audio".into(),
                mime_type: "audio/wav".into(),
                path: Some("/app/missing-on-host.wav".into()),
                data_base64: Some(base64::engine::general_purpose::STANDARD.encode(b"RIFF")),
                max_output_chars: None,
            },
        )
        .await
        .expect("fallback to dataBase64");
        assert!(input.path.is_file());
        assert!(input.ephemeral);
        drop(input);
    }
}
