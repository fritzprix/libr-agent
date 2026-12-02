//! Validation and `enigo` execution for `desktop__computerControl` actions.

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use serde_json::Value;

use crate::mcp::builtin::error_guidance::ErrorCategory;

use super::coords::validate_coordinates;
use super::input_parse::{parse_button, parse_key, parse_modifier};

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
    pub modifier_keys: Vec<Key>,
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
            if !skip_monitor_validation {
                validate_coordinates(target_x, target_y)
                    .map_err(|e| (ErrorCategory::InvalidInput, e))?;
            }
        }
        "click" | "double_click" | "right_click" | "middle_click" | "mouse_down" | "mouse_up" => {
            if let (Some(target_x), Some(target_y)) = (params.x, params.y) {
                if !skip_monitor_validation {
                    validate_coordinates(target_x, target_y)
                        .map_err(|e| (ErrorCategory::InvalidInput, e))?;
                }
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
            if !skip_monitor_validation {
                validate_coordinates(dest_x, dest_y)
                    .map_err(|e| (ErrorCategory::InvalidInput, e))?;
            }
            if let (Some(s_x), Some(s_y)) = (params.start_x, params.start_y) {
                if !skip_monitor_validation {
                    validate_coordinates(s_x, s_y).map_err(|e| (ErrorCategory::InvalidInput, e))?;
                }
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

pub(super) fn execute_action(
    params: ActionParams,
) -> Result<(String, Option<Value>), (ErrorCategory, String)> {
    let mut enigo = match Enigo::new(&Settings::default()) {
        Ok(e) => e,
        Err(enigo::NewConError::NoPermission) => {
            return Err((
                ErrorCategory::PermissionDenied,
                "Permission denied to simulate desktop input. Grant Accessibility permissions to LibrAgent in your OS settings.".to_string(),
            ));
        }
        Err(e) => {
            return Err((
                ErrorCategory::OperationFailed,
                format!("Failed to connect to display server / input simulation system: {e}"),
            ));
        }
    };

    let ActionParams {
        action,
        x,
        y,
        start_x,
        start_y,
        button_str,
        text,
        key_str,
        scroll_amount,
        axis_str,
        modifier_keys,
    } = params;

    match action.as_str() {
        "move" => {
            let target_x = x.unwrap();
            let target_y = y.unwrap();
            enigo
                .move_mouse(target_x, target_y, Coordinate::Abs)
                .map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move failed: {e}"),
                    )
                })?;
            Ok((
                format!("Successfully moved mouse cursor to (x: {target_x}, y: {target_y})"),
                None,
            ))
        }
        "click" => {
            let btn = parse_button(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?;
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move before click failed: {e}"),
                    )
                })?;
            }
            for modifier in &modifier_keys {
                enigo.key(*modifier, Direction::Press).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Pressing modifier failed: {e}"),
                    )
                })?;
            }
            enigo.button(btn, Direction::Click).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Mouse click failed: {e}"),
                )
            })?;
            for modifier in modifier_keys.iter().rev() {
                let _ = enigo.key(*modifier, Direction::Release);
            }
            let loc_str = match enigo.location() {
                Ok((cur_x, cur_y)) => format!(" at (x: {cur_x}, y: {cur_y})"),
                Err(_) => String::new(),
            };
            Ok((
                format!("Successfully clicked '{button_str}' mouse button{loc_str}"),
                None,
            ))
        }
        "double_click" => {
            let btn = parse_button(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?;
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move before double click failed: {e}"),
                    )
                })?;
            }
            for modifier in &modifier_keys {
                enigo.key(*modifier, Direction::Press).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Pressing modifier failed: {e}"),
                    )
                })?;
            }
            enigo.button(btn, Direction::Click).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("First click of double click failed: {e}"),
                )
            })?;
            std::thread::sleep(std::time::Duration::from_millis(80));
            enigo.button(btn, Direction::Click).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Second click of double click failed: {e}"),
                )
            })?;
            for modifier in modifier_keys.iter().rev() {
                let _ = enigo.key(*modifier, Direction::Release);
            }
            let loc_str = match enigo.location() {
                Ok((cur_x, cur_y)) => format!(" at (x: {cur_x}, y: {cur_y})"),
                Err(_) => String::new(),
            };
            Ok((
                format!("Successfully double clicked '{button_str}' mouse button{loc_str}"),
                None,
            ))
        }
        "right_click" => {
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move failed: {e}"),
                    )
                })?;
            }
            enigo.button(Button::Right, Direction::Click).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Right click failed: {e}"),
                )
            })?;
            let loc_str = match enigo.location() {
                Ok((cur_x, cur_y)) => format!(" at (x: {cur_x}, y: {cur_y})"),
                Err(_) => String::new(),
            };
            Ok((format!("Successfully performed right click{loc_str}"), None))
        }
        "middle_click" => {
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move failed: {e}"),
                    )
                })?;
            }
            enigo
                .button(Button::Middle, Direction::Click)
                .map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Middle click failed: {e}"),
                    )
                })?;
            let loc_str = match enigo.location() {
                Ok((cur_x, cur_y)) => format!(" at (x: {cur_x}, y: {cur_y})"),
                Err(_) => String::new(),
            };
            Ok((
                format!("Successfully performed middle click{loc_str}"),
                None,
            ))
        }
        "mouse_down" => {
            let btn = parse_button(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?;
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move failed: {e}"),
                    )
                })?;
            }
            enigo.button(btn, Direction::Press).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Mouse down failed: {e}"),
                )
            })?;
            Ok((format!("Mouse button '{button_str}' pressed down"), None))
        }
        "mouse_up" => {
            let btn = parse_button(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?;
            if let (Some(tx), Some(ty)) = (x, y) {
                enigo.move_mouse(tx, ty, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Mouse move failed: {e}"),
                    )
                })?;
            }
            enigo.button(btn, Direction::Release).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Mouse up failed: {e}"),
                )
            })?;
            Ok((format!("Mouse button '{button_str}' released"), None))
        }
        "drag" => {
            let dest_x = x.unwrap();
            let dest_y = y.unwrap();
            if let (Some(sx), Some(sy)) = (start_x, start_y) {
                enigo.move_mouse(sx, sy, Coordinate::Abs).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Move to drag start failed: {e}"),
                    )
                })?;
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            enigo.button(Button::Left, Direction::Press).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Press button for drag failed: {e}"),
                )
            })?;
            std::thread::sleep(std::time::Duration::from_millis(50));
            enigo
                .move_mouse(dest_x, dest_y, Coordinate::Abs)
                .map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Drag move failed: {e}"),
                    )
                })?;
            std::thread::sleep(std::time::Duration::from_millis(50));
            enigo
                .button(Button::Left, Direction::Release)
                .map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Release button after drag failed: {e}"),
                    )
                })?;
            Ok((
                format!("Successfully dragged mouse to (x: {dest_x}, y: {dest_y})"),
                None,
            ))
        }
        "type" => {
            let text_val = text.unwrap();
            enigo.text(&text_val).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Typing text failed: {e}"),
                )
            })?;
            Ok((
                format!("Successfully typed {} characters", text_val.chars().count()),
                None,
            ))
        }
        "key" => {
            let full_key = key_str.unwrap();
            // Check if key is a combo like "Ctrl+c" or "Alt+F4"
            let parts: Vec<&str> = full_key.split('+').collect();
            let mut all_modifiers = modifier_keys;
            let target_key_str = if parts.len() > 1 {
                for part in &parts[..parts.len() - 1] {
                    let m = parse_modifier(part).map_err(|e| (ErrorCategory::InvalidInput, e))?;
                    if !all_modifiers.contains(&m) {
                        all_modifiers.push(m);
                    }
                }
                parts[parts.len() - 1]
            } else {
                full_key.as_str()
            };

            let target_key =
                parse_key(target_key_str).map_err(|e| (ErrorCategory::InvalidInput, e))?;

            for modifier in &all_modifiers {
                enigo.key(*modifier, Direction::Press).map_err(|e| {
                    (
                        ErrorCategory::OperationFailed,
                        format!("Pressing modifier failed: {e}"),
                    )
                })?;
            }
            enigo.key(target_key, Direction::Click).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Pressing key failed: {e}"),
                )
            })?;
            for modifier in all_modifiers.iter().rev() {
                let _ = enigo.key(*modifier, Direction::Release);
            }

            Ok((format!("Successfully pressed key '{full_key}'"), None))
        }
        "scroll" => {
            let amount = scroll_amount.unwrap();
            let axis = match axis_str.to_ascii_lowercase().as_str() {
                "horizontal" => Axis::Horizontal,
                _ => Axis::Vertical,
            };
            enigo.scroll(amount, axis).map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Scroll failed: {e}"),
                )
            })?;
            Ok((
                format!("Successfully scrolled {axis_str} by {amount} clicks"),
                None,
            ))
        }
        "cursor_position" => {
            let (cur_x, cur_y) = enigo.location().map_err(|e| {
                (
                    ErrorCategory::OperationFailed,
                    format!("Failed to retrieve cursor position: {e}"),
                )
            })?;
            Ok((
                format!("Current cursor position: x={cur_x}, y={cur_y}"),
                Some(serde_json::json!({ "x": cur_x, "y": cur_y })),
            ))
        }
        _ => unreachable!(),
    }
}
