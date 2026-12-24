//! `enigo` execution for `desktop__computerControl` actions (GUI builds only).
//!
//! Parameter parsing and validation live in `params.rs` / `input_parse.rs` so
//! the container `xdotool` path (#3771) shares one source of truth; this
//! module only converts parsed names to `enigo` types and drives the host
//! display.

use enigo::{Axis, Button, Coordinate, Direction, Enigo, Key, Keyboard, Mouse, Settings};
use serde_json::Value;

use crate::mcp::builtin::error_guidance::ErrorCategory;

use super::input_parse::enigo_conv::{button_to_enigo, key_to_enigo, modifier_to_enigo};
use super::input_parse::{parse_button_name, parse_key_name, parse_modifier_name};
use super::params::ActionParams;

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
        modifier_keys: parsed_modifiers,
    } = params;
    let modifier_keys: Vec<Key> = parsed_modifiers
        .into_iter()
        .map(modifier_to_enigo)
        .collect();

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
            let btn = button_to_enigo(
                parse_button_name(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?,
            );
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
            let btn = button_to_enigo(
                parse_button_name(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?,
            );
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
            let btn = button_to_enigo(
                parse_button_name(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?,
            );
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
            let btn = button_to_enigo(
                parse_button_name(&button_str).map_err(|e| (ErrorCategory::InvalidInput, e))?,
            );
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
                    let m =
                        parse_modifier_name(part).map_err(|e| (ErrorCategory::InvalidInput, e))?;
                    let key_m = modifier_to_enigo(m);
                    if !all_modifiers.contains(&key_m) {
                        all_modifiers.push(key_m);
                    }
                }
                parts[parts.len() - 1]
            } else {
                full_key.as_str()
            };

            let target_key = key_to_enigo(
                parse_key_name(target_key_str).map_err(|e| (ErrorCategory::InvalidInput, e))?,
            );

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
