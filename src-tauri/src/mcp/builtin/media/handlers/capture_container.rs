//! Container capture path for `media__captureScreen` (#3772): `scrot` inside
//! the session container's virtual display via `docker exec`.
//!
//! The step is `docker exec -e DISPLAY=:99 <container> scrot -F -` with direct
//! argv (no shell); stdout is the PNG bytes. Decoding, region rules, size
//! limits, persistence, and the result shape all come from `capture_common`
//! so the container result is identical to the host result.

use serde_json::Value;
use tokio::process::Command as AsyncCommand;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::session_isolation::exec_target::session_image;
use crate::mcp::types::MCPResult;
use crate::repositories::SessionMetadata;
use crate::services::workspace_runtime_manager::docker_cli::{
    apply_docker_cli_env, docker_program,
};
use crate::services::workspace_runtime_manager::session_config::docker_container_name;
use crate::services::WorkspaceRuntimeManager;

use super::capture_common::{
    build_capture_result, finish_capture, parse_capture_params, screen_capture_guidance,
    CaptureScope, ScreenCaptureError, ScreenCapturePayload,
};

/// Virtual display LibrAgent starts inside the session container (#3770).
const VIRTUAL_DISPLAY: &str = ":99";
/// Xvfb geometry of the virtual display (#3770).
const VIRTUAL_DISPLAY_WIDTH: u32 = 1280;
const VIRTUAL_DISPLAY_HEIGHT: u32 = 800;
/// Desktop image that provides Xvfb, openbox, and scrot.
const DESKTOP_IMAGE_HINT: &str = "docker/Dockerfile.desktop (LibrAgent desktop image)";

/// Why the `docker exec` capture step could not produce PNG bytes.
#[derive(Debug)]
pub(super) enum CaptureExecError {
    /// The `docker exec` process itself could not be started or waited on.
    Spawn(String),
    /// The step ran but exited non-zero (or produced no image).
    NonZero {
        command: String,
        exit_code: Option<i32>,
        stderr: String,
    },
}

impl CaptureExecError {
    /// Map to a guided error that names the session image and, when the
    /// failure looks like a missing tool or missing X display, points at the
    /// desktop image instead of blaming the capture.
    fn to_guided_result(&self, session: &SessionMetadata) -> MCPResult {
        let image = session_image(session);
        let base = |message: String| {
            guided_error(ErrorCategory::OperationFailed, message, ToolGroup::Media)
                .with_guidance(screen_capture_guidance())
                .to_mcp_result()
        };
        match self {
            CaptureExecError::Spawn(msg) => base(format!(
                "{msg} The session container runs the image '{image}'."
            )),
            CaptureExecError::NonZero {
                command,
                exit_code,
                stderr,
            } => {
                let stderr_lower = stderr.to_ascii_lowercase();
                let missing_tool_or_display = matches!(exit_code, Some(126 | 127))
                    || stderr_lower.contains("executable file not found")
                    || stderr_lower.contains("oci runtime exec failed")
                    || stderr_lower.contains("can't open display")
                    || stderr_lower.contains("cannot open display")
                    || stderr_lower.contains("unable to open display")
                    || stderr_lower.contains("failed to open display")
                    || stderr_lower.contains("unable to connect to display")
                    || stderr_lower.contains("failed to connect to display");
                if missing_tool_or_display {
                    base(format!(
                        "Screen capture could not run inside the session container: '{command}' failed (exit {exit_code:?}). stderr: {stderr}\nThe image of this session is '{image}'. captureScreen needs {DESKTOP_IMAGE_HINT}, which provides Xvfb :99 and scrot. Recreate the session with that image, or install the tools inside the container."
                    ))
                } else {
                    base(format!(
                        "Screen capture step failed inside the session container: '{command}' exited with code {exit_code:?}. stderr: {stderr}"
                    ))
                }
            }
        }
    }
}

/// Capture step argv: PNG of the full virtual display to stdout.
///
/// The issue draft's `scrot -F - png` also works, but scrot 1.12.1 warns
/// "ignoring extraneous non-option argument: png" on stderr; `-F -` alone is
/// the same stdout capture without the noise.
pub(super) fn scrot_argv() -> Vec<String> {
    vec!["scrot".to_string(), "-F".to_string(), "-".to_string()]
}

/// `docker exec` arguments for the capture step (direct argv, no shell).
pub(super) fn docker_exec_args(container: &str) -> Vec<String> {
    let mut args = vec![
        "exec".to_string(),
        "-e".to_string(),
        format!("DISPLAY={VIRTUAL_DISPLAY}"),
    ];
    args.push(container.to_string());
    args.extend(scrot_argv());
    args
}

/// Run the `docker exec` capture step and return the PNG bytes.
async fn docker_exec_png(container: &str) -> Result<Vec<u8>, CaptureExecError> {
    let command = format!("docker {}", docker_exec_args(container).join(" "));
    let mut cmd = AsyncCommand::new(docker_program());
    apply_docker_cli_env(&mut cmd);
    cmd.args(docker_exec_args(container));
    cmd.kill_on_drop(true);

    let output = cmd.output().await.map_err(|e| {
        CaptureExecError::Spawn(format!(
            "Failed to start 'docker exec' for the session container: {e}"
        ))
    })?;

    if !output.status.success() {
        return Err(CaptureExecError::NonZero {
            command,
            exit_code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    if output.stdout.is_empty() {
        return Err(CaptureExecError::NonZero {
            command,
            exit_code: output.status.code(),
            stderr: "'scrot' exited successfully but produced no image data".to_string(),
        });
    }
    Ok(output.stdout)
}

/// Decode the captured PNG and run the shared crop/encode/limit pipeline.
/// The virtual display has origin (0, 0), no DPI scaling, and its "monitor"
/// size is the captured image size, so scales compute to 1.0 and crop origins
/// to the region x/y (#3772).
fn process_captured_png(
    png: &[u8],
    region: Option<(i32, i32, u32, u32)>,
) -> Result<ScreenCapturePayload, ScreenCaptureError> {
    let decoded = image::load_from_memory(png).map_err(|e| {
        (
            ErrorCategory::OperationFailed,
            format!(
                "Failed to decode the screenshot PNG captured inside the session container: {e}"
            ),
        )
    })?;
    let full_image = decoded.to_rgba8();
    let scope = CaptureScope {
        display_index: 0,
        monitor_x: 0,
        monitor_y: 0,
        monitor_width: full_image.width(),
        monitor_height: full_image.height(),
        scale_factor: 1.0,
    };
    finish_capture(full_image, region, &scope)
}

/// Error for a `display_index` other than 0 in a Docker session.
fn container_display_index_error(display_index: usize) -> MCPResult {
    guided_error(
        ErrorCategory::InvalidInput,
        format!(
            "Parameter 'display_index' must be 0 in Docker sessions: the session container has a single virtual display (:99, {VIRTUAL_DISPLAY_WIDTH}x{VIRTUAL_DISPLAY_HEIGHT}), got {display_index}."
        ),
        ToolGroup::Media,
    )
    .with_guidance(screen_capture_guidance())
    .to_mcp_result()
}

/// Run the executor and build the final result (shared by the real handler
/// and tests with a fake runner).
pub(super) async fn run_capture_and_build<F, Fut>(
    region: Option<(i32, i32, u32, u32)>,
    session: &SessionMetadata,
    workspace_dir: &std::path::Path,
    session_id: &str,
    mut exec: F,
) -> Result<MCPResult, String>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<Vec<u8>, CaptureExecError>>,
{
    let container = match docker_container_name(session) {
        Ok(name) => name,
        Err(e) => {
            return Ok(guided_error(
                ErrorCategory::InvalidState,
                format!("Failed to resolve the session container name: {e}"),
                ToolGroup::Media,
            )
            .with_guidance(screen_capture_guidance())
            .to_mcp_result());
        }
    };

    let png = match exec(container).await {
        Ok(png) => png,
        Err(exec_err) => return Ok(exec_err.to_guided_result(session)),
    };

    let payload = match process_captured_png(&png, region) {
        Ok(payload) => payload,
        Err((category, err_msg)) => {
            return Ok(guided_error(category, err_msg, ToolGroup::Media)
                .with_guidance(screen_capture_guidance())
                .to_mcp_result());
        }
    };

    Ok(build_capture_result(payload, 0, workspace_dir, session_id))
}

/// Dispatched handler for Docker sessions with a virtual display (#3772).
pub(super) async fn handle_container_capture(
    session: &SessionMetadata,
    args: Value,
    workspace_dir: std::path::PathBuf,
    session_id: String,
) -> Result<MCPResult, String> {
    // 1. Validate parameters with the host path's rules and error text.
    let params = match parse_capture_params(&args) {
        Ok(params) => params,
        Err((category, err_msg)) => {
            return Ok(guided_error(category, err_msg, ToolGroup::Media)
                .with_guidance(screen_capture_guidance())
                .to_mcp_result());
        }
    };

    // 2. The virtual display is a single screen.
    if params.display_index != 0 {
        return Ok(container_display_index_error(params.display_index));
    }

    // 3. Make sure the session container runs first (may pull the image).
    if let Err(e) = WorkspaceRuntimeManager::prepare_mcp_container(session).await {
        return Ok(guided_error(
            ErrorCategory::InvalidState,
            format!("Failed to prepare the session container for screen capture: {e}"),
            ToolGroup::Media,
        )
        .with_guidance(screen_capture_guidance())
        .to_mcp_result());
    }

    // 4. Capture via `docker exec` and build the shared result.
    run_capture_and_build(
        params.region,
        session,
        &workspace_dir,
        &session_id,
        |container| async move { docker_exec_png(&container).await },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::session_isolation::exec_target::test_docker_session;
    use crate::mcp::types::MCPContent;
    use crate::models::workspace_isolation::DockerWorkspaceConfig;

    fn vd_session() -> SessionMetadata {
        test_docker_session(DockerWorkspaceConfig {
            image: Some("libragent-session-desktop:latest".to_string()),
            virtual_display: true,
            ..Default::default()
        })
    }

    fn test_png(width: u32, height: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(width, height, image::Rgba([30, 60, 90, 255]));
        super::super::capture_common::encode_rgba_png(&img).unwrap()
    }

    fn temp_workspace(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "capture-container-test-{}-{}",
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn structured(res: &MCPResult) -> serde_json::Value {
        res.structured_content.clone().unwrap()
    }

    fn text_of(res: &MCPResult) -> String {
        res.content
            .as_ref()
            .and_then(|items| items.first())
            .and_then(|item| match item {
                MCPContent::Text { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[test]
    fn scrot_argv_is_direct_no_shell() {
        assert_eq!(scrot_argv(), vec!["scrot", "-F", "-"]);
        let args = docker_exec_args("libragent-session-x");
        assert_eq!(
            args,
            vec![
                "exec",
                "-e",
                "DISPLAY=:99",
                "libragent-session-x",
                "scrot",
                "-F",
                "-"
            ]
        );
    }

    #[tokio::test]
    async fn fake_runner_full_capture_result_keys() {
        let png = test_png(64, 48);
        let ws = temp_workspace("full");
        let res = run_capture_and_build(None, &vd_session(), &ws, "docker-session", |_c| {
            let png = png.clone();
            async move { Ok(png) }
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        assert_eq!(res.is_error, Some(false));
        let sc = structured(&res);
        assert_eq!(sc["display_index"], 0);
        assert_eq!(sc["width"], 64);
        assert_eq!(sc["height"], 48);
        assert_eq!(sc["mime_type"], "image/png");
        assert_eq!(sc["coordinate_space"], "image_local");
        assert_eq!(sc["origin_x"], 0);
        assert_eq!(sc["origin_y"], 0);
        assert_eq!(sc["width_scale"], 1.0);
        assert_eq!(sc["height_scale"], 1.0);
        assert_eq!(sc["scale_factor"], 1.0);
        assert_eq!(sc["monitor_width"], 64);
        assert_eq!(sc["monitor_height"], 48);
        // bytes = the re-encoded PNG length (decode -> crop -> encode).
        let expected_bytes = {
            let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
            super::super::capture_common::encode_rgba_png(&decoded)
                .unwrap()
                .len()
        };
        assert_eq!(sc["bytes"], expected_bytes);

        // Text + image content items, like the host path.
        let items = res.content.as_ref().unwrap();
        assert_eq!(items.len(), 2);
        assert!(text_of(&res).contains("Screenshot captured (64x48"));
        assert!(
            matches!(&items[1], MCPContent::Image { data: Some(_), uri: Some(_), mime_type } if mime_type == "image/png")
        );
    }

    #[tokio::test]
    async fn fake_runner_region_capture_crops_and_sets_origin() {
        let png = test_png(64, 48);
        let ws = temp_workspace("region");
        let res = run_capture_and_build(
            Some((10, 12, 20, 30)),
            &vd_session(),
            &ws,
            "docker-session",
            |_c| {
                let png = png.clone();
                async move { Ok(png) }
            },
        )
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        let sc = structured(&res);
        assert_eq!(sc["width"], 20);
        assert_eq!(sc["height"], 30);
        // Virtual display origin is (0,0): crop origin == region x/y, scales 1.0.
        assert_eq!(sc["origin_x"], 10);
        assert_eq!(sc["origin_y"], 12);
        assert_eq!(sc["width_scale"], 1.0);
        assert_eq!(sc["height_scale"], 1.0);
        assert_eq!(sc["monitor_width"], 64);
        assert_eq!(sc["monitor_height"], 48);
        assert!(text_of(&res).contains("Screen area image-local (10, 12, 20x30) on display 0"));
    }

    #[tokio::test]
    async fn fake_runner_out_of_bounds_region_matches_host_error() {
        let png = test_png(64, 48);
        let ws = temp_workspace("oob");
        let res = run_capture_and_build(
            Some((50, 40, 20, 20)),
            &vd_session(),
            &ws,
            "docker-session",
            |_c| {
                let png = png.clone();
                async move { Ok(png) }
            },
        )
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(
            text.contains(
                "Screen area (50, 40, 20x20) exceeds monitor image bounds (64x48) on display 0"
            ),
            "{text}"
        );
    }

    #[tokio::test]
    async fn fake_runner_missing_scrot_names_desktop_image() {
        let ws = temp_workspace("missing");
        let res = run_capture_and_build(None, &vd_session(), &ws, "docker-session", |_c| async {
            Err(CaptureExecError::NonZero {
                command: "docker exec -e DISPLAY=:99 libragent-session-docker-session scrot -F -"
                    .to_string(),
                exit_code: Some(127),
                stderr: "sh: scrot: not found".to_string(),
            })
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(text.contains("libragent-session-desktop:latest"), "{text}");
        assert!(text.contains("Dockerfile.desktop"), "{text}");
    }

    #[tokio::test]
    async fn fake_runner_missing_display_names_desktop_image() {
        let ws = temp_workspace("nodisp");
        let res = run_capture_and_build(None, &vd_session(), &ws, "docker-session", |_c| async {
            Err(CaptureExecError::NonZero {
                command: "docker exec -e DISPLAY=:99 libragent-session-docker-session scrot -F -"
                    .to_string(),
                exit_code: Some(1),
                stderr: "scrot: cannot open display".to_string(),
            })
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        let text = text_of(&res);
        assert!(text.contains("Dockerfile.desktop"), "{text}");
    }

    #[tokio::test]
    async fn fake_runner_generic_failure_does_not_blame_the_image() {
        let ws = temp_workspace("generic");
        let res = run_capture_and_build(None, &vd_session(), &ws, "docker-session", |_c| async {
            Err(CaptureExecError::NonZero {
                command: "docker exec ... scrot -F -".to_string(),
                exit_code: Some(1),
                stderr: "some other failure".to_string(),
            })
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        let text = text_of(&res);
        assert!(text.contains("exited with code"), "{text}");
        assert!(!text.contains("Dockerfile.desktop"), "{text}");
    }

    #[tokio::test]
    async fn invalid_png_is_operation_failed() {
        let ws = temp_workspace("badpng");
        let res = run_capture_and_build(None, &vd_session(), &ws, "docker-session", |_c| async {
            Ok(b"not a png".to_vec())
        })
        .await
        .unwrap();
        std::fs::remove_dir_all(&ws).ok();

        assert_eq!(res.is_error, Some(true));
        assert!(
            text_of(&res).contains("Failed to decode"),
            "{}",
            text_of(&res)
        );
    }

    #[test]
    fn display_index_nonzero_error_is_guided() {
        let res = container_display_index_error(1);
        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(text.contains("display_index"), "{text}");
        assert!(text.contains("must be 0"), "{text}");
        assert!(text.contains("1280x800"), "{text}");
    }

    #[test]
    fn parse_capture_params_matches_host_rules() {
        // Partial region -> same error text as the host path.
        let err = parse_capture_params(&serde_json::json!({ "x": 1, "y": 2 })).unwrap_err();
        assert_eq!(err.0, ErrorCategory::InvalidInput);
        assert!(err.1.contains("Incomplete region parameters"), "{}", err.1);

        // Non-positive width.
        let err = parse_capture_params(&serde_json::json!({
            "x": 1, "y": 2, "width": 0, "height": 3
        }))
        .unwrap_err();
        assert!(err.1.contains("positive integer"), "{}", err.1);

        // Negative display_index.
        let err = parse_capture_params(&serde_json::json!({ "display_index": -1 })).unwrap_err();
        assert!(err.1.contains("non-negative integer"), "{}", err.1);

        // Defaults.
        let parsed = parse_capture_params(&serde_json::json!({})).unwrap();
        assert_eq!(parsed.display_index, 0);
        assert_eq!(parsed.region, None);
    }
}
