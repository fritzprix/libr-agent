//! Container virtual-display path for `desktop__computerControl` (#3771).
//!
//! In a Docker session whose managed container runs the virtual display
//! (`virtual_display: true`, #3770: Xvfb `:99` 1280x800x24 + openbox), input
//! is routed to `xdotool` / `xclip` inside the session container via
//! `docker exec` — never to the host display. Sessions without a virtual
//! display (and attached containers, whose display LibrAgent cannot start)
//! are rejected with guidance instead of silently controlling the host.

use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command as AsyncCommand;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::session_isolation::exec_target::session_image;
use crate::mcp::types::MCPResult;
use crate::repositories::SessionMetadata;
use crate::services::workspace_runtime_manager::docker_cli::{
    apply_docker_cli_env, docker_program,
};
use crate::services::workspace_runtime_manager::session_config::docker_container_name;

use super::coords::{map_optional_point, parse_coord_args, ImageCoordMapping};
use super::input_parse::parse_modifier_names;
use super::params::{build_computer_control_result, validate_action, ActionParams};
use super::xdotool::{build_steps, parse_xy_shell, ContainerStep};

/// Virtual display LibrAgent starts inside the session container (#3770).
const VIRTUAL_DISPLAY: &str = ":99";
/// Xvfb geometry of the virtual display (#3770) — the container's screen bounds.
const VIRTUAL_DISPLAY_WIDTH: i32 = 1280;
const VIRTUAL_DISPLAY_HEIGHT: i32 = 800;
/// Desktop image that provides Xvfb, openbox, xdotool, and xclip.
const DESKTOP_IMAGE_HINT: &str = "docker/Dockerfile.desktop (LibrAgent desktop image)";

/// Result of one executed `docker exec` step.
#[derive(Debug, Clone)]
pub(super) struct StepOutput {
    pub stdout: String,
}

/// Why a `docker exec` step could not produce a result.
#[derive(Debug, Clone)]
pub(super) enum StepExecError {
    /// The `docker exec` process itself could not be started or waited on.
    Spawn(String),
    /// The step ran but exited non-zero.
    NonZero {
        command: String,
        exit_code: Option<i32>,
        stderr: String,
    },
}

impl StepExecError {
    /// Map to a guided error that names the session image and, when the
    /// failure looks like a missing tool or missing X display, points at the
    /// desktop image instead of blaming the input.
    fn to_guided_result(&self, session: &SessionMetadata) -> MCPResult {
        let image = session_image(session);
        match self {
            StepExecError::Spawn(msg) => guided_error(
                ErrorCategory::OperationFailed,
                format!("{msg} The session container runs the image '{image}'."),
                ToolGroup::Desktop,
            )
            .to_mcp_result(),
            StepExecError::NonZero {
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
                    guided_error(
                        ErrorCategory::OperationFailed,
                        format!(
                            "Desktop control could not run inside the session container: '{command}' failed (exit {:?}). stderr: {stderr}\nThe image of this session is '{image}'. Desktop control needs {DESKTOP_IMAGE_HINT}, which provides Xvfb :99, xdotool, and xclip. Recreate the session with that image, or install the tools inside the container.",
                            exit_code
                        ),
                        ToolGroup::Desktop,
                    )
                    .to_mcp_result()
                } else {
                    guided_error(
                        ErrorCategory::OperationFailed,
                        format!(
                            "Desktop control step failed inside the session container: '{command}' exited with code {:?}. stderr: {stderr}",
                            exit_code
                        ),
                        ToolGroup::Desktop,
                    )
                    .to_mcp_result()
                }
            }
        }
    }
}

/// Run steps sequentially through the injected executor; stops at the first
/// error. Steps are passed by value (owned) so the injected future need not
/// borrow its argument. Generic over the executor so unit tests can drive the
/// sequence with a fake runner and assert ordering without Docker.
pub(super) async fn run_steps<F, Fut>(
    steps: &[ContainerStep],
    mut exec: F,
) -> Result<Vec<StepOutput>, StepExecError>
where
    F: FnMut(ContainerStep) -> Fut,
    Fut: std::future::Future<Output = Result<StepOutput, StepExecError>>,
{
    let mut outputs = Vec::with_capacity(steps.len());
    for step in steps.iter().cloned() {
        outputs.push(exec(step).await?);
    }
    Ok(outputs)
}

/// Execute one step inside the session container:
/// `docker exec -e DISPLAY=:99 [-i] <container> <argv…>` (direct argv, no shell).
async fn docker_exec_step(
    container: &str,
    step: &ContainerStep,
) -> Result<StepOutput, StepExecError> {
    let command = step.argv.join(" ");
    let mut cmd = AsyncCommand::new(docker_program());
    apply_docker_cli_env(&mut cmd);
    cmd.arg("exec");
    cmd.arg("-e").arg(format!("DISPLAY={VIRTUAL_DISPLAY}"));
    if step.stdin.is_some() {
        cmd.arg("-i");
    }
    cmd.arg(container);
    cmd.args(&step.argv);
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);
    if step.stdin.is_some() {
        cmd.stdin(std::process::Stdio::piped());
    }

    let mut child = cmd.spawn().map_err(|e| {
        StepExecError::Spawn(format!(
            "Failed to start 'docker exec' for the session container: {e}"
        ))
    })?;
    if let (Some(data), Some(mut stdin)) = (step.stdin.clone(), child.stdin.take()) {
        // Write stdin in a task so a full pipe cannot deadlock the child.
        tokio::spawn(async move {
            let _ = stdin.write_all(&data).await;
            let _ = stdin.shutdown().await;
        });
    }
    let output = child.wait_with_output().await.map_err(|e| {
        StepExecError::Spawn(format!(
            "'docker exec' for the session container failed: {e}"
        ))
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let exit_code = output.status.code();
    if !output.status.success() {
        return Err(StepExecError::NonZero {
            command,
            exit_code,
            stderr,
        });
    }
    Ok(StepOutput { stdout })
}

/// Dispatched handler for Docker sessions with a virtual display (#3771).
pub(super) async fn handle_container_control(
    session: &SessionMetadata,
    args: Value,
) -> Result<MCPResult, String> {
    // 1. Extract action (same first check as the host path).
    let action = match args.get("action").and_then(|v| v.as_str()) {
        Some(a) => a.trim().to_ascii_lowercase(),
        None => {
            return Ok(guided_error(
                ErrorCategory::MissingRequiredParam,
                "Missing required parameter 'action'.",
                ToolGroup::Desktop,
            )
            .to_mcp_result());
        }
    };

    // 2. `window_pid` scopes input to a host window; inside the container all
    // input is already scoped to the single virtual display.
    if args.get("window_pid").is_some() {
        return Ok(guided_error(
            ErrorCategory::InvalidInput,
            "Parameter 'window_pid' is not supported in Docker sessions: LibrAgent does not track window ownership inside the session container, and all input is already scoped to the container's virtual display (:99).",
            ToolGroup::Desktop,
        )
        .to_mcp_result());
    }

    // 3. Coordinate mapping args (identical validation and errors as the host).
    let parsed = match parse_coord_args(&args) {
        Ok(p) => p,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
    };
    if let Some(idx) = parsed.display_index {
        if idx != 0 {
            return Ok(guided_error(
                ErrorCategory::InvalidInput,
                format!(
                    "Parameter 'display_index' must be 0 in Docker sessions: the session container has a single virtual display (:99, {VIRTUAL_DISPLAY_WIDTH}x{VIRTUAL_DISPLAY_HEIGHT}), got {idx}."
                ),
                ToolGroup::Desktop,
            )
            .to_mcp_result());
        }
    }

    let mapping = if let Some((ox, oy)) = parsed.origin {
        Some(ImageCoordMapping {
            origin_x: ox,
            origin_y: oy,
            width_scale: parsed.width_scale,
            height_scale: parsed.height_scale,
        })
    } else if parsed.display_index == Some(0) {
        Some(ImageCoordMapping {
            origin_x: 0,
            origin_y: 0,
            width_scale: parsed.width_scale,
            height_scale: parsed.height_scale,
        })
    } else {
        None
    };

    let raw_x = args.get("x").and_then(|v| v.as_i64()).map(|v| v as i32);
    let raw_y = args.get("y").and_then(|v| v.as_i64()).map(|v| v as i32);
    let raw_start_x = args
        .get("start_x")
        .and_then(|v| v.as_i64())
        .map(|v| v as i32);
    let raw_start_y = args
        .get("start_y")
        .and_then(|v| v.as_i64())
        .map(|v| v as i32);

    let (x, y) = match map_optional_point(raw_x, raw_y, mapping) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
    };
    let (start_x, start_y) = match map_optional_point(raw_start_x, raw_start_y, mapping) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
    };

    // 4. Virtual-display bounds check (half-open, like the host monitor check).
    for point in [(x, y), (start_x, start_y)] {
        if let (Some(px), Some(py)) = point {
            if !(0..VIRTUAL_DISPLAY_WIDTH).contains(&px)
                || !(0..VIRTUAL_DISPLAY_HEIGHT).contains(&py)
            {
                return Ok(guided_error(
                    ErrorCategory::InvalidInput,
                    format!(
                        "Coordinates (x: {px}, y: {py}) are outside the session container's virtual display (:99, {VIRTUAL_DISPLAY_WIDTH}x{VIRTUAL_DISPLAY_HEIGHT}). Prefer media__captureScreen then desktop__computerControl with display_index 0 + image-pixel x/y."
                    ),
                    ToolGroup::Desktop,
                )
                .to_mcp_result());
            }
        }
    }

    // 5. Modifiers and shared action parameters.
    let modifier_keys = match parse_modifier_names(&args) {
        Ok(keys) => keys,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
    };

    let params = ActionParams {
        action,
        x,
        y,
        start_x,
        start_y,
        button_str: args
            .get("button")
            .and_then(|v| v.as_str())
            .unwrap_or("left")
            .to_string(),
        text: args
            .get("text")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        key_str: args
            .get("key")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        scroll_amount: args
            .get("scroll_amount")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32),
        axis_str: args
            .get("axis")
            .and_then(|v| v.as_str())
            .unwrap_or("vertical")
            .to_string(),
        modifier_keys,
    };

    // Monitor validation is skipped: step 4 already checked the virtual display.
    if let Err((category, err_msg)) = validate_action(&params, true) {
        return Ok(guided_error(category, err_msg, ToolGroup::Desktop).to_mcp_result());
    }

    // 6. Build the xdotool/xclip steps and run them in the session container.
    let steps = match build_steps(&params) {
        Ok(steps) => steps,
        Err((category, err_msg)) => {
            return Ok(guided_error(category, err_msg, ToolGroup::Desktop).to_mcp_result());
        }
    };

    let container = match docker_container_name(session) {
        Ok(name) => name,
        Err(e) => {
            return Ok(guided_error(
                ErrorCategory::InvalidState,
                format!("Failed to resolve the session container name: {e}"),
                ToolGroup::Desktop,
            )
            .to_mcp_result());
        }
    };

    let container_ref = container.clone();
    let outputs = run_steps(&steps, |step| {
        let container = container_ref.clone();
        async move { docker_exec_step(&container, &step).await }
    })
    .await;
    let outputs = match outputs {
        Ok(outputs) => outputs,
        Err(exec_err) => return Ok(exec_err.to_guided_result(session)),
    };

    // 7. Success messages mirror the host path exactly.
    let (msg, data) = match params.action.as_str() {
        "move" => (
            format!(
                "Successfully moved mouse cursor to (x: {}, y: {})",
                params.x.unwrap(),
                params.y.unwrap()
            ),
            None,
        ),
        "click" => (
            format!(
                "Successfully clicked '{}' mouse button{}",
                params.button_str,
                click_loc_str(&params, &outputs)
            ),
            None,
        ),
        "double_click" => (
            format!(
                "Successfully double clicked '{}' mouse button{}",
                params.button_str,
                click_loc_str(&params, &outputs)
            ),
            None,
        ),
        "right_click" => (
            format!(
                "Successfully performed right click{}",
                click_loc_str(&params, &outputs)
            ),
            None,
        ),
        "middle_click" => (
            format!(
                "Successfully performed middle click{}",
                click_loc_str(&params, &outputs)
            ),
            None,
        ),
        "mouse_down" => (
            format!("Mouse button '{}' pressed down", params.button_str),
            None,
        ),
        "mouse_up" => (
            format!("Mouse button '{}' released", params.button_str),
            None,
        ),
        "drag" => (
            format!(
                "Successfully dragged mouse to (x: {}, y: {})",
                params.x.unwrap(),
                params.y.unwrap()
            ),
            None,
        ),
        "type" => {
            let text = params.text.clone().unwrap();
            (
                format!("Successfully typed {} characters", text.chars().count()),
                None,
            )
        }
        "key" => (
            format!(
                "Successfully pressed key '{}'",
                params.key_str.clone().unwrap()
            ),
            None,
        ),
        "scroll" => (
            format!(
                "Successfully scrolled {} by {} clicks",
                params.axis_str,
                params.scroll_amount.unwrap()
            ),
            None,
        ),
        "cursor_position" => {
            let stdout = outputs.last().map(|o| o.stdout.as_str()).unwrap_or("");
            match parse_xy_shell(stdout) {
                Some((cur_x, cur_y)) => (
                    format!("Current cursor position: x={cur_x}, y={cur_y}"),
                    Some(serde_json::json!({ "x": cur_x, "y": cur_y })),
                ),
                None => {
                    return Ok(guided_error(
                        ErrorCategory::OperationFailed,
                        "Failed to read the cursor position from 'xdotool getmouselocation' inside the session container.",
                        ToolGroup::Desktop,
                    )
                    .to_mcp_result());
                }
            }
        }
        _ => unreachable!("validate_action rejected unknown actions"),
    };

    Ok(build_computer_control_result(
        msg, data, mapping, raw_x, raw_y, x, y,
    ))
}

/// ` at (x: …, y: …)` suffix for click-family actions: the explicit target
/// when given, otherwise the position reported by the trailing
/// `getmouselocation` step (host reads the live cursor; identical within the
/// virtual display bounds).
fn click_loc_str(params: &ActionParams, outputs: &[StepOutput]) -> String {
    if let (Some(tx), Some(ty)) = (params.x, params.y) {
        return format!(" at (x: {tx}, y: {ty})");
    }
    match outputs.last().and_then(|o| parse_xy_shell(&o.stdout)) {
        Some((cx, cy)) => format!(" at (x: {cx}, y: {cy})"),
        None => String::new(),
    }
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

    fn step(argv: &[&str]) -> ContainerStep {
        ContainerStep {
            argv: argv.iter().map(|s| s.to_string()).collect(),
            stdin: None,
        }
    }

    #[tokio::test]
    async fn run_steps_executes_in_order() {
        let steps = vec![
            step(&["xdotool", "mousemove", "1", "2"]),
            step(&["xdotool", "click", "1"]),
        ];
        let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log2 = std::sync::Arc::clone(&log);
        let outputs = run_steps(&steps, move |s| {
            let log2 = std::sync::Arc::clone(&log2);
            async move {
                log2.lock().unwrap().push(s.argv.join(" "));
                Ok(StepOutput {
                    stdout: String::new(),
                })
            }
        })
        .await
        .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            vec!["xdotool mousemove 1 2", "xdotool click 1"]
        );
        assert_eq!(outputs.len(), 2);
    }

    #[tokio::test]
    async fn run_steps_stops_at_first_error() {
        let steps = vec![
            step(&["xdotool", "click", "1"]),
            step(&["xdotool", "keyup", "ctrl"]),
        ];
        let err = run_steps(&steps, |_s| async {
            Err(StepExecError::NonZero {
                command: "xdotool click 1".to_string(),
                exit_code: Some(127),
                stderr: "sh: xdotool: not found".to_string(),
            })
        })
        .await
        .unwrap_err();
        assert!(matches!(
            err,
            StepExecError::NonZero {
                exit_code: Some(127),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn window_pid_is_rejected() {
        let res = handle_container_control(
            &vd_session(),
            serde_json::json!({ "action": "click", "window_pid": 4242 }),
        )
        .await
        .unwrap();
        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(text.contains("window_pid"), "{text}");
        assert!(text.contains("virtual display"), "{text}");
    }

    #[tokio::test]
    async fn display_index_nonzero_is_rejected() {
        let res = handle_container_control(
            &vd_session(),
            serde_json::json!({ "action": "click", "display_index": 1 }),
        )
        .await
        .unwrap();
        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(text.contains("display_index"), "{text}");
        assert!(text.contains("must be 0"), "{text}");
    }

    #[tokio::test]
    async fn out_of_bounds_coordinates_are_rejected() {
        let res = handle_container_control(
            &vd_session(),
            serde_json::json!({ "action": "move", "x": 5000, "y": 10 }),
        )
        .await
        .unwrap();
        assert_eq!(res.is_error, Some(true));
        let text = text_of(&res);
        assert!(
            text.contains("outside the session container's virtual display"),
            "{text}"
        );
        assert!(text.contains("1280x800"), "{text}");
    }

    #[tokio::test]
    async fn missing_action_is_guided() {
        let res = handle_container_control(&vd_session(), serde_json::json!({}))
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(true));
        assert!(text_of(&res).contains("action"), "{}", text_of(&res));
    }

    #[tokio::test]
    async fn display_index_zero_with_origin_maps_and_bounds_checks() {
        // Origin (0,0) + scale 1 + image pixel inside bounds: passes the
        // bounds check and fails later at docker exec — which cannot run in
        // unit tests, so we only assert it is NOT one of the early rejections.
        let res = handle_container_control(
            &vd_session(),
            serde_json::json!({
                "action": "move",
                "display_index": 0,
                "x": 100,
                "y": 200,
            }),
        )
        .await
        .unwrap();
        // Either a docker exec failure (OperationFailed) or success — never an
        // early InvalidInput about coordinates.
        let text = text_of(&res);
        assert!(!text.contains("outside the session container"), "{text}");
    }
}
