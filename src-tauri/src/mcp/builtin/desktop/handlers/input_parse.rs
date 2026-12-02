//! Mouse button, modifier, and keyboard key name parsers for `enigo`.

use enigo::{Button, Key};
use serde_json::Value;

/// Parse a string into an `enigo::Button`.
pub(super) fn parse_button(s: &str) -> Result<Button, String> {
    match s.to_ascii_lowercase().as_str() {
        "left" => Ok(Button::Left),
        "right" => Ok(Button::Right),
        "middle" => Ok(Button::Middle),
        other => Err(format!(
            "Unsupported mouse button '{other}'. Allowed values: 'left', 'right', 'middle'."
        )),
    }
}

/// Parse a modifier key name into an `enigo::Key`.
pub(super) fn parse_modifier(s: &str) -> Result<Key, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Ok(Key::Control),
        "alt" | "opt" | "option" => Ok(Key::Alt),
        "shift" => Ok(Key::Shift),
        "meta" | "cmd" | "command" | "super" | "win" | "windows" => Ok(Key::Meta),
        other => Err(format!(
            "Unsupported modifier '{other}'. Allowed modifiers: 'ctrl', 'alt', 'shift', 'meta'."
        )),
    }
}

/// Extract and parse the optional `modifiers` string array from tool arguments.
pub(super) fn parse_modifiers(args: &Value) -> Result<Vec<Key>, String> {
    let mut modifier_keys = Vec::new();
    if let Some(arr) = args.get("modifiers").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(mod_str) = item.as_str() {
                modifier_keys.push(parse_modifier(mod_str)?);
            }
        }
    }
    Ok(modifier_keys)
}

/// Parse a key name or single character into an `enigo::Key`.
pub(super) fn parse_key(s: &str) -> Result<Key, String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err("Key name cannot be empty.".to_string());
    }

    // Check known named keys
    match trimmed.to_ascii_lowercase().as_str() {
        "return" | "enter" => Ok(Key::Return),
        "tab" => Ok(Key::Tab),
        "space" => Ok(Key::Space),
        "backspace" => Ok(Key::Backspace),
        "escape" | "esc" => Ok(Key::Escape),
        "delete" | "del" => Ok(Key::Delete),
        "home" => Ok(Key::Home),
        "end" => Ok(Key::End),
        "pageup" | "page_up" => Ok(Key::PageUp),
        "pagedown" | "page_down" => Ok(Key::PageDown),
        "up" | "arrowup" | "arrow_up" => Ok(Key::UpArrow),
        "down" | "arrowdown" | "arrow_down" => Ok(Key::DownArrow),
        "left" | "arrowleft" | "arrow_left" => Ok(Key::LeftArrow),
        "right" | "arrowright" | "arrow_right" => Ok(Key::RightArrow),
        "capslock" | "caps_lock" => Ok(Key::CapsLock),
        "f1" => Ok(Key::F1),
        "f2" => Ok(Key::F2),
        "f3" => Ok(Key::F3),
        "f4" => Ok(Key::F4),
        "f5" => Ok(Key::F5),
        "f6" => Ok(Key::F6),
        "f7" => Ok(Key::F7),
        "f8" => Ok(Key::F8),
        "f9" => Ok(Key::F9),
        "f10" => Ok(Key::F10),
        "f11" => Ok(Key::F11),
        "f12" => Ok(Key::F12),
        "ctrl" | "control" => Ok(Key::Control),
        "alt" | "opt" | "option" => Ok(Key::Alt),
        "shift" => Ok(Key::Shift),
        "meta" | "cmd" | "command" | "super" | "win" | "windows" => Ok(Key::Meta),
        _ => {
            // Check if it's a single unicode char
            let mut chars = trimmed.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                Ok(Key::Unicode(ch))
            } else {
                Err(format!(
                    "Unrecognized key name '{trimmed}'. For text entry, use action: 'type'. For special keys, use one of: 'Return', 'Enter', 'Tab', 'Space', 'Backspace', 'Escape', 'Delete', 'Home', 'End', 'PageUp', 'PageDown', 'Up', 'Down', 'Left', 'Right', 'CapsLock', 'F1'-'F12', or modifier names."
                ))
            }
        }
    }
}
