//! Shared action parameters and validation for `desktop__computerControl`,
//! used by both the host (`enigo`) path and the container virtual-display
//! (`xdotool`) path (#3771).

use serde_json::Value;

use crate::mcp::builtin::error_guidance::ErrorCategory;
use crate::mcp::types::MCPResult;

#[cfg(feature = "gui")]
use super::coords::validate_coordinates;
use super::coords::ImageCoordMapping;
use super::input_parse::ParsedModifier;

pub(super) struct ActionParams {
    pub action: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub start_x: Option<i32>,
    pub start_y: Option<i32>,
    pub button_str: String,
    pub text: Option<String>,
    pub key_str: Option<String>,
    pub scroll_amount: Option<i32>,
    pub axis_str: String,
    pub modifier_keys: Vec<ParsedModifier>,
}

/// Monitor-bounds check for one coordinate pair. The `xcap` interrogation only
/// exists in GUI builds; headless builds skip it (the container path applies
/// its own virtual-display bounds instead).
#[cfg(feature = "gui")]
fn check_bounds(
    x: i32,
    y: i32,
    skip_monitor_validation: bool,
) -> Result<(), (ErrorCategory, String)> {
    if skip_monitor_validation {
        return Ok(());
    }
    validate_coordinates(x, y).map_err(|e| (ErrorCategory::InvalidInput, e))
}

#[cfg(not(feature = "gui"))]
fn check_bounds(
    _x: i32,
    _y: i32,
    _skip_monitor_validation: bool,
) -> Result<(), (ErrorCategory, String)> {
    Ok(())
}

pub(super) fn validate_action(
    params: &ActionParams,
    skip_monitor_validation: bool,
) -> Result<(), (ErrorCategory, String)> {
    match params.action.as_str() {
        "move" => {
            let (target_x, target_y) = match (params.x, params.y) {
                (Some(x_val), Some(y_val)) => (x_val, y_val),
                _ => {
                    return Err((
                        ErrorCategory::MissingRequiredParam,
                        "Action 'move' requires both 'x' and 'y' coordinates.".to_string(),
                    ));
                }
            };
            check_bounds(target_x, target_y, skip_monitor_validation)?;
        }
        "click" | "double_click" | "right_click" | "middle_click" | "mouse_down" | "mouse_up" => {
            if let (Some(target_x), Some(target_y)) = (params.x, params.y) {
                check_bounds(target_x, target_y, skip_monitor_validation)?;
            } else if (params.x.is_some() && params.y.is_none())
                || (params.x.is_none() && params.y.is_some())
            {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Coordinates must provide both 'x' and 'y' or neither (to use current cursor position)."
                        .to_string(),
                ));
            }
        }
        "drag" => {
            let (dest_x, dest_y) = match (params.x, params.y) {
                (Some(x_val), Some(y_val)) => (x_val, y_val),
                _ => {
                    return Err((
                        ErrorCategory::MissingRequiredParam,
                        "Action 'drag' requires target destination coordinates 'x' and 'y'."
                            .to_string(),
                    ));
                }
            };
            check_bounds(dest_x, dest_y, skip_monitor_validation)?;
            if let (Some(s_x), Some(s_y)) = (params.start_x, params.start_y) {
                check_bounds(s_x, s_y, skip_monitor_validation)?;
            } else if (params.start_x.is_some() && params.start_y.is_none())
                || (params.start_x.is_none() && params.start_y.is_some())
            {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Both 'start_x' and 'start_y' must be provided if specifying drag start coordinates."
                        .to_string(),
                ));
            }
        }
        "type" => {
            let text_val = params.text.as_deref().ok_or_else(|| {
                (
                    ErrorCategory::MissingRequiredParam,
                    "Action 'type' requires parameter 'text'.".to_string(),
                )
            })?;
            if text_val.len() > 10_000 {
                return Err((
                    ErrorCategory::InvalidInput,
                    format!(
                        "Text parameter exceeds maximum allowed length of 10,000 characters (got {}).",
                        text_val.len()
                    ),
                ));
            }
            if text_val.contains('\0') {
                return Err((
                    ErrorCategory::InvalidInput,
                    "Text string cannot contain null bytes.".to_string(),
                ));
            }
        }
        "key" => {
            if params.key_str.is_none() {
                return Err((
                    ErrorCategory::MissingRequiredParam,
                    "Action 'key' requires parameter 'key'.".to_string(),
                ));
            }
        }
        "scroll" => {
            if params.scroll_amount.is_none() {
                return Err((
                    ErrorCategory::MissingRequiredParam,
                    "Action 'scroll' requires parameter 'scroll_amount' (positive or negative integer)."
                        .to_string(),
                ));
            }
        }
        "cursor_position" => {
            // No additional parameters required
        }
        other => {
            return Err((
                ErrorCategory::InvalidInput,
                format!(
                    "Unknown action '{other}'. Supported actions: click, double_click, right_click, middle_click, move, mouse_down, mouse_up, drag, type, key, scroll, cursor_position."
                ),
            ));
        }
    }
    Ok(())
}

/// Assemble the tool result shared by both paths: the success text (with the
/// image→absolute conversion note when coordinates were mapped) and the
/// `structured_content` payload (#3771 keeps the container path's result shape
/// identical to the host path's).
pub(super) fn build_computer_control_result(
    msg: String,
    data: Option<Value>,
    mapping: Option<ImageCoordMapping>,
    raw_x: Option<i32>,
    raw_y: Option<i32>,
    x: Option<i32>,
    y: Option<i32>,
) -> MCPResult {
    let msg = match (mapping, raw_x, raw_y, x, y) {
        (Some(_), Some(ix), Some(iy), Some(ax), Some(ay)) if (ix, iy) != (ax, ay) => {
            format!("{msg}\nConverted image-local ({ix}, {iy}) → absolute ({ax}, {ay}).")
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
    res
}
