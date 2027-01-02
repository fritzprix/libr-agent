//! `captureScreen` tool handler: session routing (#3772) and the host
//! (`xcap`) capture path.
//!
//! Routing mirrors `desktop__computerControl` (#3771): a call is dispatched by
//! the calling session's workspace isolation — host sessions capture the host
//! display via `xcap` (GUI builds), Docker sessions with a virtual display
//! capture the container display via `scrot` (`capture_container.rs`), and
//! everything else is rejected with guidance. The host display is never
//! captured for a Docker session.

use serde_json::Value;

#[cfg(feature = "gui")]
use xcap::Monitor;

use super::capture_common::screen_capture_guidance;
#[cfg(feature = "gui")]
use super::capture_common::{
    build_capture_result, finish_capture, parse_capture_params, CaptureScope, ScreenCaptureError,
    ScreenCapturePayload,
};
use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::session_isolation::exec_target::StdioExecTarget;
use crate::mcp::types::MCPResult;
use crate::repositories::SessionMetadata;

/// Where `captureScreen` runs for one call (#3772).
#[derive(Debug)]
pub(super) enum CaptureRoute {
    /// Host display via `xcap` — only chosen in GUI builds.
    Host,
    /// The session container's virtual display via `scrot`.
    Container(Box<SessionMetadata>),
    /// Rejected with a guided error; never falls back to the host display.
    Rejected((ErrorCategory, String)),
}

fn headless_host_message() -> String {
    "Screen capture on the host requires the LibrAgent GUI app: this process is headless (no display session to capture). In a Docker session with virtualDisplay: true, capture is routed to the container's virtual display instead.".to_string()
}

/// Pure routing decision for tests: given a resolved exec target and whether
/// this build has GUI capture support, where does the call go?
pub(super) fn select_capture_route(target: &StdioExecTarget, gui_available: bool) -> CaptureRoute {
    match target {
        StdioExecTarget::Host => {
            if gui_available {
                CaptureRoute::Host
            } else {
                CaptureRoute::Rejected((ErrorCategory::InvalidState, headless_host_message()))
            }
        }
        StdioExecTarget::Container(session) => {
            let config = session.docker_config.as_ref();
            let virtual_display = config.map(|c| c.virtual_display).unwrap_or(false);
            if let Some(container) = config.and_then(|c| c.attach_container_name()) {
                CaptureRoute::Rejected((
                    ErrorCategory::InvalidState,
                    format!(
                        "This session is attached to the existing container '{container}': LibrAgent did not create it, so it cannot start a virtual display inside it, and screen capture is never taken from the host display for a Docker session. Run captureScreen from a host session in the GUI app, or create a managed Docker session with virtualDisplay: true using the LibrAgent desktop image (docker/Dockerfile.desktop)."
                    ),
                ))
            } else if !virtual_display {
                CaptureRoute::Rejected((
                    ErrorCategory::InvalidState,
                    format!(
                        "Session '{}' has no virtual display, and screen capture is never taken from the host display for a Docker session. Recreate the session with virtualDisplay: true using the LibrAgent desktop image (docker/Dockerfile.desktop), or run captureScreen from a host session in the GUI app.",
                        session.id
                    ),
                ))
            } else {
                CaptureRoute::Container(Box::new((**session).clone()))
            }
        }
    }
}

/// Handle the `captureScreen` tool: route by the calling session (#3772).
pub async fn handle_capture_screen(
    args: Value,
    workspace_dir: std::path::PathBuf,
    session_id: String,
) -> Result<MCPResult, String> {
    let target = match StdioExecTarget::for_session(Some(&session_id)).await {
        Ok(target) => target,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidState, e, ToolGroup::Media)
                    .with_guidance(screen_capture_guidance())
                    .to_mcp_result(),
            );
        }
    };

    match select_capture_route(&target, cfg!(feature = "gui")) {
        CaptureRoute::Host => host_capture_screen(args, workspace_dir, session_id).await,
        CaptureRoute::Container(session) => {
            super::capture_container::handle_container_capture(
                &session,
                args,
                workspace_dir,
                session_id,
            )
            .await
        }
        CaptureRoute::Rejected((category, msg)) => {
            Ok(guided_error(category, msg, ToolGroup::Media)
                .with_guidance(screen_capture_guidance())
                .to_mcp_result())
        }
    }
}

/// Host-display capture (GUI builds): `xcap::Monitor` + crop + PNG, unchanged
/// behavior from before #3772.
#[cfg(feature = "gui")]
async fn host_capture_screen(
    args: Value,
    workspace_dir: std::path::PathBuf,
    session_id: String,
) -> Result<MCPResult, String> {
    // 1-2. Validate display_index and region parameters (shared rules).
    let params = match parse_capture_params(&args) {
        Ok(params) => params,
        Err((category, err_msg)) => {
            return Ok(guided_error(category, err_msg, ToolGroup::Media)
                .with_guidance(screen_capture_guidance())
                .to_mcp_result());
        }
    };

    // 3. Perform blocking screen capture
    let display_index = params.display_index;
    let capture_task = tokio::task::spawn_blocking(
        move || -> Result<ScreenCapturePayload, ScreenCaptureError> {
            let monitors = Monitor::all().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Failed to enumerate display monitors: {e}"),
                )
            })?;

            if monitors.is_empty() {
                return Err((
                    ErrorCategory::ResourceNotFound,
                    "No active display monitors found on the system.".to_string(),
                ));
            }

            let monitor = monitors.get(params.display_index).ok_or_else(|| {
                (
                    ErrorCategory::InvalidInput,
                    format!(
                        "Display index {} is out of range. Available displays: 0 to {}.",
                        params.display_index,
                        monitors.len().saturating_sub(1)
                    ),
                )
            })?;

            let monitor_x = monitor.x().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!(
                        "Failed to read monitor X origin for display {}: {e}",
                        params.display_index
                    ),
                )
            })?;
            let monitor_y = monitor.y().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!(
                        "Failed to read monitor Y origin for display {}: {e}",
                        params.display_index
                    ),
                )
            })?;
            let monitor_width = monitor.width().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!(
                        "Failed to read monitor width for display {}: {e}",
                        params.display_index
                    ),
                )
            })?;
            let monitor_height = monitor.height().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!(
                        "Failed to read monitor height for display {}: {e}",
                        params.display_index
                    ),
                )
            })?;
            let scale_factor = monitor.scale_factor().unwrap_or(1.0);

            let full_image = monitor.capture_image().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Failed to capture display {}: {e}", params.display_index),
                )
            })?;

            let scope = CaptureScope {
                display_index: params.display_index,
                monitor_x,
                monitor_y,
                monitor_width,
                monitor_height,
                scale_factor,
            };
            finish_capture(full_image, params.region, &scope)
        },
    );

    let capture_result = match capture_task.await {
        Ok(res) => res,
        Err(join_err) => {
            return Ok(guided_error(
                ErrorCategory::OperationFailed,
                format!("Screen capture worker task panicked or failed: {join_err}"),
                ToolGroup::Media,
            )
            .with_guidance(screen_capture_guidance())
            .to_mcp_result());
        }
    };

    match capture_result {
        Ok(payload) => Ok(build_capture_result(
            payload,
            display_index,
            &workspace_dir,
            &session_id,
        )),
        Err((category, err_msg)) => Ok(guided_error(category, err_msg, ToolGroup::Media)
            .with_guidance(screen_capture_guidance())
            .to_mcp_result()),
    }
}

/// Non-GUI builds never reach the host path (`select_capture_route` rejects
/// it); this arm exists so the match compiles and stays defensive.
#[cfg(not(feature = "gui"))]
async fn host_capture_screen(
    _args: Value,
    _workspace_dir: std::path::PathBuf,
    _session_id: String,
) -> Result<MCPResult, String> {
    Ok(guided_error(
        ErrorCategory::InvalidState,
        headless_host_message(),
        ToolGroup::Media,
    )
    .with_guidance(screen_capture_guidance())
    .to_mcp_result())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::session_isolation::exec_target::test_docker_session;
    use crate::models::workspace_isolation::DockerWorkspaceConfig;

    fn vd_session() -> SessionMetadata {
        test_docker_session(DockerWorkspaceConfig {
            image: Some("libragent-session-desktop:latest".to_string()),
            virtual_display: true,
            ..Default::default()
        })
    }

    #[test]
    fn host_target_routes_to_host_in_gui_build() {
        assert!(matches!(
            select_capture_route(&StdioExecTarget::Host, true),
            CaptureRoute::Host
        ));
    }

    #[test]
    fn host_target_is_rejected_in_headless_build() {
        match select_capture_route(&StdioExecTarget::Host, false) {
            CaptureRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("headless"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn docker_session_with_virtual_display_routes_to_container() {
        match select_capture_route(&StdioExecTarget::Container(Box::new(vd_session())), true) {
            CaptureRoute::Container(session) => assert_eq!(session.id, "docker-session"),
            other => panic!("expected container route, got {other:?}"),
        }
    }

    #[test]
    fn container_route_does_not_depend_on_gui_flag() {
        // The container path needs no host GUI; both flags route the same.
        for gui in [true, false] {
            assert!(matches!(
                select_capture_route(&StdioExecTarget::Container(Box::new(vd_session())), gui),
                CaptureRoute::Container(_)
            ));
        }
    }

    #[test]
    fn docker_session_without_virtual_display_is_rejected() {
        let session = test_docker_session(DockerWorkspaceConfig {
            image: Some("libragent-session:latest".to_string()),
            ..Default::default()
        });
        match select_capture_route(&StdioExecTarget::Container(Box::new(session)), true) {
            CaptureRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("virtualDisplay"), "{msg}");
                assert!(msg.contains("never taken from the host display"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn attached_container_is_rejected() {
        let session = test_docker_session(DockerWorkspaceConfig {
            attach_container: Some("my-container".to_string()),
            virtual_display: false,
            ..Default::default()
        });
        match select_capture_route(&StdioExecTarget::Container(Box::new(session)), true) {
            CaptureRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("my-container"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }
}
