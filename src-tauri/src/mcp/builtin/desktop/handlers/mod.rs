//! `desktop__computerControl` handler facade, session routing, and coordinate/window exports.
//!
//! Routing (#3771): a call is dispatched by the *calling session's* workspace
//! isolation — host sessions drive the host display via `enigo` (GUI builds),
//! Docker sessions with a virtual display drive `xdotool`/`xclip` inside the
//! session container, and everything else is rejected with guidance. Desktop
//! input never falls through to the host display from a Docker session.

#[cfg(feature = "gui")]
mod actions;
mod container;
mod coords;
mod input_parse;
mod params;
mod window;
mod xdotool;

pub use coords::{
    resolve_image_coord_mapping, resolve_image_to_absolute_scales, ImageCoordMapping,
    DEFAULT_IMAGE_TO_ABSOLUTE_SCALE,
};
#[cfg(feature = "gui")]
pub use window::window_bounds_by_pid;
pub use window::{clamp_to_window_bounds, pick_window_by_pid, WindowBounds};

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::session_isolation::exec_target::StdioExecTarget;
use crate::mcp::types::MCPResult;
use crate::repositories::SessionMetadata;

#[cfg(feature = "gui")]
use actions::execute_action;
#[cfg(feature = "gui")]
use coords::map_optional_point;
#[cfg(feature = "gui")]
use input_parse::parse_modifier_names;
#[cfg(feature = "gui")]
use params::{validate_action, ActionParams};
#[cfg(feature = "gui")]
use window::{clamp_optional_point, resolve_window_scope_bounds};

/// Where `desktop__computerControl` input goes for one call (#3771).
#[derive(Debug)]
pub(super) enum ControlRoute {
    /// Host display via `enigo` — only chosen in GUI builds.
    Host,
    /// The session container's virtual display via `xdotool`/`xclip`.
    Container(Box<SessionMetadata>),
    /// Rejected with a guided error; never falls back to the host display.
    Rejected((ErrorCategory, String)),
}

fn headless_host_message() -> String {
    "Desktop control on the host requires the LibrAgent GUI app: this process is headless (no display session to drive). In a Docker session with virtualDisplay: true, desktop control is routed to the container's virtual display instead.".to_string()
}

/// Pure routing decision for tests: given a resolved exec target and whether
/// this build has GUI input support, where does the call go?
pub(super) fn select_route(target: &StdioExecTarget, gui_available: bool) -> ControlRoute {
    match target {
        StdioExecTarget::Host => {
            if gui_available {
                ControlRoute::Host
            } else {
                ControlRoute::Rejected((ErrorCategory::InvalidState, headless_host_message()))
            }
        }
        StdioExecTarget::Container(session) => {
            let config = session.docker_config.as_ref();
            let virtual_display = config.map(|c| c.virtual_display).unwrap_or(false);
            if let Some(container) = config.and_then(|c| c.attach_container_name()) {
                ControlRoute::Rejected((
                    ErrorCategory::InvalidState,
                    format!(
                        "This session is attached to the existing container '{container}': LibrAgent did not create it, so it cannot start a virtual display inside it, and desktop input is never routed to the host display from a Docker session. Run desktop control from a host session in the GUI app, or create a managed Docker session with virtualDisplay: true using the LibrAgent desktop image (docker/Dockerfile.desktop)."
                    ),
                ))
            } else if !virtual_display {
                ControlRoute::Rejected((
                    ErrorCategory::InvalidState,
                    format!(
                        "Session '{}' has no virtual display, and desktop input is never routed to the host display from a Docker session. Recreate the session with virtualDisplay: true using the LibrAgent desktop image (docker/Dockerfile.desktop), or run desktop control from a host session in the GUI app.",
                        session.id
                    ),
                ))
            } else {
                ControlRoute::Container(Box::new((**session).clone()))
            }
        }
    }
}

/// Dispatched handler for `desktop__computerControl`: resolves the calling
/// session's execution target and routes to the host or container path (#3771).
///
/// `session_id` is the session the tool call belongs to; `None` means a host
/// (app-level) call.
pub async fn route_computer_control(
    args: Value,
    session_id: Option<String>,
) -> Result<MCPResult, String> {
    let target = match StdioExecTarget::for_session(session_id.as_deref()).await {
        Ok(target) => target,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidState, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
    };

    match select_route(&target, cfg!(feature = "gui")) {
        ControlRoute::Host => host_control(args).await,
        ControlRoute::Container(session) => {
            container::handle_container_control(&session, args).await
        }
        ControlRoute::Rejected((category, msg)) => {
            Ok(guided_error(category, msg, ToolGroup::Desktop).to_mcp_result())
        }
    }
}

/// Host path entry (GUI builds): drives the host display via `enigo`.
#[cfg(feature = "gui")]
async fn host_control(args: Value) -> Result<MCPResult, String> {
    handle_computer_control(args).await
}

/// Non-GUI builds never reach the host path (`select_route` rejects it); this
/// arm exists so the match compiles and stays defensive.
#[cfg(not(feature = "gui"))]
async fn host_control(_args: Value) -> Result<MCPResult, String> {
    Ok(guided_error(
        ErrorCategory::InvalidState,
        headless_host_message(),
        ToolGroup::Desktop,
    )
    .to_mcp_result())
}

/// Host-display handler for `desktop__computerControl` (GUI builds only).
#[cfg(feature = "gui")]
pub async fn handle_computer_control(args: Value) -> Result<MCPResult, String> {
    // 1. Extract action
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

    // 2. Resolve coordinate mapping, optional PID-scoped window clamp, and modifiers
    let mapping = match resolve_image_coord_mapping(&args) {
        Ok(m) => m,
        Err(e) => {
            return Ok(
                guided_error(ErrorCategory::InvalidInput, e, ToolGroup::Desktop).to_mcp_result(),
            );
        }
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

    // Optional PID-scoped window clamp (#2902): when `window_pid` is set,
    // coordinates are clamped to that PID's window so input can never touch
    // another process's windows.
    let window_scope_bounds = match resolve_window_scope_bounds(&args) {
        Ok(bounds) => bounds,
        Err((category, err_msg)) => {
            return Ok(guided_error(category, err_msg, ToolGroup::Desktop).to_mcp_result());
        }
    };

    let (x, y) = clamp_optional_point(x, y, window_scope_bounds);
    let (start_x, start_y) = clamp_optional_point(start_x, start_y, window_scope_bounds);
    let skip_monitor_validation = window_scope_bounds.is_some();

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

    // 3. Validate action parameters
    if let Err((category, err_msg)) = validate_action(&params, skip_monitor_validation) {
        return Ok(guided_error(category, err_msg, ToolGroup::Desktop).to_mcp_result());
    }

    // 4. Execute OS input in spawn_blocking and format response
    let join_res = tokio::task::spawn_blocking(move || execute_action(params)).await;

    match join_res {
        Ok(exec_result) => match exec_result {
            Ok((msg, data)) => Ok(params::build_computer_control_result(
                msg, data, mapping, raw_x, raw_y, x, y,
            )),
            Err((category, err_msg)) => {
                Ok(guided_error(category, err_msg, ToolGroup::Desktop).to_mcp_result())
            }
        },
        Err(join_err) => Ok(guided_error(
            ErrorCategory::InternalError,
            format!("Desktop control execution task failed: {join_err}"),
            ToolGroup::Desktop,
        )
        .to_mcp_result()),
    }
}

#[cfg(all(test, feature = "gui"))]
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
            select_route(&StdioExecTarget::Host, true),
            ControlRoute::Host
        ));
    }

    #[test]
    fn host_target_is_rejected_in_headless_build() {
        match select_route(&StdioExecTarget::Host, false) {
            ControlRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("headless"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn docker_session_with_virtual_display_routes_to_container() {
        match select_route(&StdioExecTarget::Container(Box::new(vd_session())), true) {
            ControlRoute::Container(session) => assert_eq!(session.id, "docker-session"),
            other => panic!("expected container route, got {other:?}"),
        }
    }

    #[test]
    fn docker_session_without_virtual_display_is_rejected() {
        let session = test_docker_session(DockerWorkspaceConfig {
            image: Some("libragent-session:latest".to_string()),
            ..Default::default()
        });
        match select_route(&StdioExecTarget::Container(Box::new(session)), true) {
            ControlRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("virtualDisplay"), "{msg}");
                assert!(msg.contains("never routed to the host display"), "{msg}");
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
        match select_route(&StdioExecTarget::Container(Box::new(session)), true) {
            ControlRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("my-container"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
    }

    #[test]
    fn container_route_does_not_depend_on_gui_flag() {
        // The container path needs no host GUI; both flags route the same.
        for gui in [true, false] {
            assert!(matches!(
                select_route(&StdioExecTarget::Container(Box::new(vd_session())), gui),
                ControlRoute::Container(_)
            ));
        }
    }
}
