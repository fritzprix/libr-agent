//! `desktop__computerControl` handler facade and coordinate/window exports.

mod actions;
mod coords;
mod input_parse;
mod window;

pub use coords::{
    resolve_image_coord_mapping, resolve_image_to_absolute_scales, ImageCoordMapping,
    DEFAULT_IMAGE_TO_ABSOLUTE_SCALE,
};
pub use window::{clamp_to_window_bounds, pick_window_by_pid, window_bounds_by_pid, WindowBounds};

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::types::MCPResult;

use actions::{execute_action, validate_action, ActionParams};
use coords::map_optional_point;
use input_parse::parse_modifiers;
use window::{clamp_optional_point, resolve_window_scope_bounds};

/// Dispatched handler for `desktop__computerControl`.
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

    let modifier_keys = match parse_modifiers(&args) {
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
            Ok((msg, data)) => {
                let msg = match (mapping, raw_x, raw_y, x, y) {
                    (Some(_), Some(ix), Some(iy), Some(ax), Some(ay)) if (ix, iy) != (ax, ay) => {
                        format!(
                            "{msg}\nConverted image-local ({ix}, {iy}) → absolute ({ax}, {ay})."
                        )
                    }
                    _ => msg,
                };
                let mut res = MCPResult::success(&msg);
                if let Some(data) = data {
                    res.structured_content = Some(data);
                } else if let (Some(ax), Some(ay)) = (x, y) {
                    res.structured_content = Some(serde_json::json!({
                        "x": ax,
                        "y": ay,
                        "image_x": raw_x,
                        "image_y": raw_y,
                        "coordinate_space": if mapping.is_some() { "image_local_input" } else { "absolute" }
                    }));
                }
                Ok(res)
            }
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
