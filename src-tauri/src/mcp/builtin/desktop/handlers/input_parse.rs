//! Mouse button, modifier, and keyboard key name parsers for desktop control.
//!
//! Name parsing is platform-independent and shared by both execution paths
//! (#3771): the host path converts to `enigo` types, the container virtual
//! display path converts to `xdotool`/`xclip` argv (see `xdotool.rs`). Only
//! the conversions are feature-gated; the tables and error messages are one
//! source of truth.

use serde_json::Value;

/// Logical mouse button (platform-independent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ButtonName {
    Left,
    Right,
    Middle,
}

/// Logical modifier key (platform-independent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParsedModifier {
    Ctrl,
    Alt,
    Shift,
    Meta,
}

/// Logical keyboard key (platform-independent).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParsedKey {
    Return,
    Tab,
    Space,
    Backspace,
    Escape,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    CapsLock,
    Function(u8),
    Ctrl,
    Alt,
    Shift,
    Meta,
    Char(char),
}

pub(super) fn parse_button_name(s: &str) -> Result<ButtonName, String> {
    match s.to_ascii_lowercase().as_str() {
        "left" => Ok(ButtonName::Left),
        "right" => Ok(ButtonName::Right),
        "middle" => Ok(ButtonName::Middle),
        other => Err(format!(
            "Unsupported mouse button '{other}'. Allowed values: 'left', 'right', 'middle'."
        )),
    }
}

pub(super) fn parse_modifier_name(s: &str) -> Result<ParsedModifier, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Ok(ParsedModifier::Ctrl),
        "alt" | "opt" | "option" => Ok(ParsedModifier::Alt),
        "shift" => Ok(ParsedModifier::Shift),
        "meta" | "cmd" | "command" | "super" | "win" | "windows" => Ok(ParsedModifier::Meta),
        other => Err(format!(
            "Unsupported modifier '{other}'. Allowed modifiers: 'ctrl', 'alt', 'shift', 'meta'."
        )),
    }
}

pub(super) fn parse_modifier_names(args: &Value) -> Result<Vec<ParsedModifier>, String> {
    let mut modifiers = Vec::new();
    if let Some(arr) = args.get("modifiers").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(mod_str) = item.as_str() {
                modifiers.push(parse_modifier_name(mod_str)?);
            }
        }
    }
    Ok(modifiers)
}

pub(super) fn parse_key_name(s: &str) -> Result<ParsedKey, String> {
    let trimmed = s.trim();

    if trimmed.is_empty() {
        return Err("Key name cannot be empty.".to_string());
    }

    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "return" | "enter" => Ok(ParsedKey::Return),
        "tab" => Ok(ParsedKey::Tab),
        "space" => Ok(ParsedKey::Space),
        "backspace" => Ok(ParsedKey::Backspace),
        "escape" | "esc" => Ok(ParsedKey::Escape),
        "delete" | "del" => Ok(ParsedKey::Delete),
        "home" => Ok(ParsedKey::Home),
        "end" => Ok(ParsedKey::End),
        "pageup" | "page_up" => Ok(ParsedKey::PageUp),
        "pagedown" | "page_down" => Ok(ParsedKey::PageDown),
        "up" | "arrowup" | "arrow_up" => Ok(ParsedKey::Up),
        "down" | "arrowdown" | "arrow_down" => Ok(ParsedKey::Down),
        "left" | "arrowleft" | "arrow_left" => Ok(ParsedKey::Left),
        "right" | "arrowright" | "arrow_right" => Ok(ParsedKey::Right),
        "capslock" | "caps_lock" => Ok(ParsedKey::CapsLock),
        "ctrl" | "control" => Ok(ParsedKey::Ctrl),
        "alt" | "opt" | "option" => Ok(ParsedKey::Alt),
        "shift" => Ok(ParsedKey::Shift),
        "meta" | "cmd" | "command" | "super" | "win" | "windows" => Ok(ParsedKey::Meta),
        _ => {
            // Function keys F1-F12
            if let Some(rest) = lower.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u8>() {
                    if (1..=12).contains(&n) {
                        return Ok(ParsedKey::Function(n));
                    }
                }
            }
            let mut chars = trimmed.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                Ok(ParsedKey::Char(ch))
            } else {
                Err(format!(
                    "Unrecognized key name '{trimmed}'. For text entry, use action: 'type'. For special keys, use one of: 'Return', 'Enter', 'Tab', 'Space', 'Backspace', 'Escape', 'Delete', 'Home', 'End', 'PageUp', 'PageDown', 'Up', 'Down', 'Left', 'Right', 'CapsLock', 'F1'-'F12', or modifier names."
                ))
            }
        }
    }
}

/// Convert parsed names to `enigo` types (GUI builds only).
#[cfg(feature = "gui")]
pub(super) mod enigo_conv {
    use enigo::{Button, Key};

    use super::{ButtonName, ParsedKey, ParsedModifier};

    pub(crate) fn button_to_enigo(b: ButtonName) -> Button {
        match b {
            ButtonName::Left => Button::Left,
            ButtonName::Right => Button::Right,
            ButtonName::Middle => Button::Middle,
        }
    }

    pub(crate) fn modifier_to_enigo(m: ParsedModifier) -> Key {
        match m {
            ParsedModifier::Ctrl => Key::Control,
            ParsedModifier::Alt => Key::Alt,
            ParsedModifier::Shift => Key::Shift,
            ParsedModifier::Meta => Key::Meta,
        }
    }

    pub(crate) fn key_to_enigo(k: ParsedKey) -> Key {
        match k {
            ParsedKey::Return => Key::Return,
            ParsedKey::Tab => Key::Tab,
            ParsedKey::Space => Key::Space,
            ParsedKey::Backspace => Key::Backspace,
            ParsedKey::Escape => Key::Escape,
            ParsedKey::Delete => Key::Delete,
            ParsedKey::Home => Key::Home,
            ParsedKey::End => Key::End,
            ParsedKey::PageUp => Key::PageUp,
            ParsedKey::PageDown => Key::PageDown,
            ParsedKey::Up => Key::UpArrow,
            ParsedKey::Down => Key::DownArrow,
            ParsedKey::Left => Key::LeftArrow,
            ParsedKey::Right => Key::RightArrow,
            ParsedKey::CapsLock => Key::CapsLock,
            ParsedKey::Function(n) => match n {
                1 => Key::F1,
                2 => Key::F2,
                3 => Key::F3,
                4 => Key::F4,
                5 => Key::F5,
                6 => Key::F6,
                7 => Key::F7,
                8 => Key::F8,
                9 => Key::F9,
                10 => Key::F10,
                11 => Key::F11,
                _ => Key::F12,
            },
            ParsedKey::Ctrl => Key::Control,
            ParsedKey::Alt => Key::Alt,
            ParsedKey::Shift => Key::Shift,
            ParsedKey::Meta => Key::Meta,
            ParsedKey::Char(c) => Key::Unicode(c),
        }
    }
}

#[cfg(all(test, feature = "gui"))]
mod tests {
    use super::*;

    #[test]
    fn parse_key_valid_names() {
        assert!(parse_key_name("Return").is_ok());
        assert!(parse_key_name("Tab").is_ok());
        assert!(parse_key_name("space").is_ok());
        assert!(parse_key_name("Escape").is_ok());
        assert!(parse_key_name("Delete").is_ok());
        assert!(parse_key_name("Home").is_ok());
        assert!(parse_key_name("End").is_ok());
        assert!(parse_key_name("PageUp").is_ok());
        assert!(parse_key_name("PageDown").is_ok());
        assert!(parse_key_name("Up").is_ok());
        assert!(parse_key_name("Down").is_ok());
        assert!(parse_key_name("Left").is_ok());
        assert!(parse_key_name("Right").is_ok());
        assert!(parse_key_name("CapsLock").is_ok());
        assert!(parse_key_name("F1").is_ok());
        assert!(parse_key_name("F12").is_ok());
        assert!(parse_key_name("ctrl").is_ok());
        assert!(parse_key_name("alt").is_ok());
        assert!(parse_key_name("shift").is_ok());
        assert!(parse_key_name("meta").is_ok());
        assert!(parse_key_name("A").is_ok());
        assert!(parse_key_name("b").is_ok());
        assert!(parse_key_name("1").is_ok());
    }

    #[test]
    fn parse_key_invalid_names() {
        assert!(parse_key_name("").is_err());
        assert!(parse_key_name("   ").is_err());
        assert!(parse_key_name("InvalidKey").is_err());
        assert!(parse_key_name("AB").is_err());
    }

    #[test]
    fn parse_button_valid() {
        assert_eq!(parse_button_name("left").unwrap(), ButtonName::Left);
        assert_eq!(parse_button_name("LEFT").unwrap(), ButtonName::Left);
        assert_eq!(parse_button_name("right").unwrap(), ButtonName::Right);
        assert_eq!(parse_button_name("middle").unwrap(), ButtonName::Middle);
    }

    #[test]
    fn parse_button_invalid() {
        assert!(parse_button_name("invalid").is_err());
        assert!(parse_button_name("").is_err());
        assert!(parse_button_name("up").is_err());
    }

    #[test]
    fn parse_modifier_valid() {
        assert!(parse_modifier_name("ctrl").is_ok());
        assert!(parse_modifier_name("control").is_ok());
        assert!(parse_modifier_name("CTRL").is_ok());
        assert!(parse_modifier_name("alt").is_ok());
        assert!(parse_modifier_name("opt").is_ok());
        assert!(parse_modifier_name("option").is_ok());
        assert!(parse_modifier_name("shift").is_ok());
        assert!(parse_modifier_name("meta").is_ok());
        assert!(parse_modifier_name("cmd").is_ok());
        assert!(parse_modifier_name("command").is_ok());
        assert!(parse_modifier_name("super").is_ok());
        assert!(parse_modifier_name("win").is_ok());
        assert!(parse_modifier_name("windows").is_ok());
    }

    #[test]
    fn parse_modifier_invalid() {
        assert!(parse_modifier_name("invalid").is_err());
        assert!(parse_modifier_name("").is_err());
        assert!(parse_modifier_name("ctrl alt").is_err());
    }

    #[test]
    fn parse_key_aliases_and_case() {
        assert_eq!(parse_key_name("ENTER").unwrap(), ParsedKey::Return);
        assert_eq!(parse_key_name("enter").unwrap(), ParsedKey::Return);
        assert_eq!(parse_key_name("esc").unwrap(), ParsedKey::Escape);
        assert_eq!(parse_key_name("DEL").unwrap(), ParsedKey::Delete);
        assert_eq!(parse_key_name("page_up").unwrap(), ParsedKey::PageUp);
        assert_eq!(parse_key_name("pagedown").unwrap(), ParsedKey::PageDown);
        assert_eq!(parse_key_name("arrow_up").unwrap(), ParsedKey::Up);
        assert_eq!(parse_key_name("ArrowDown").unwrap(), ParsedKey::Down);
        assert_eq!(parse_key_name("f5").unwrap(), ParsedKey::Function(5));
        assert_eq!(parse_key_name("F10").unwrap(), ParsedKey::Function(10));
        assert_eq!(parse_key_name("a").unwrap(), ParsedKey::Char('a'));
        // "f13" and beyond are not recognized as function keys
        assert!(parse_key_name("f13").is_err());
        assert!(parse_key_name("f0").is_err());
    }

    #[test]
    fn parse_key_modifiers_are_keys() {
        assert_eq!(parse_key_name("ctrl").unwrap(), ParsedKey::Ctrl);
        assert_eq!(parse_key_name("alt").unwrap(), ParsedKey::Alt);
        assert_eq!(parse_key_name("shift").unwrap(), ParsedKey::Shift);
        assert_eq!(parse_key_name("meta").unwrap(), ParsedKey::Meta);
        assert_eq!(parse_key_name("cmd").unwrap(), ParsedKey::Meta);
    }
}
