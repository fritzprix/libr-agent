//! `xdotool` / `xclip` argv construction for the container virtual-display path
//! (#3771).
//!
//! Pure functions only — no Docker, no process spawning. `container.rs`
//! executes the returned [`ContainerStep`]s via `docker exec`; tests here
//! assert the exact argv per action so the routing stays verifiable without a
//! container.

use super::input_parse::{
    parse_button_name, parse_key_name, parse_modifier_name, ButtonName, ParsedKey, ParsedModifier,
};
use super::params::ActionParams;
use crate::mcp::builtin::error_guidance::ErrorCategory;

/// X11 mouse button numbers used by `xdotool click` / `mousedown` / `mouseup`.
pub(super) fn button_number(button: ButtonName) -> u8 {
    match button {
        ButtonName::Left => 1,
        ButtonName::Middle => 2,
        ButtonName::Right => 3,
    }
}

/// X11 keysym name for a parsed modifier (`meta` maps to `super` on X11).
pub(super) fn modifier_keysym(modifier: ParsedModifier) -> &'static str {
    match modifier {
        ParsedModifier::Ctrl => "ctrl",
        ParsedModifier::Alt => "alt",
        ParsedModifier::Shift => "shift",
        ParsedModifier::Meta => "super",
    }
}

/// X11 keysym name for a parsed key.
pub(super) fn key_keysym(key: &ParsedKey) -> String {
    match key {
        ParsedKey::Return => "Return".to_string(),
        ParsedKey::Tab => "Tab".to_string(),
        ParsedKey::Space => "space".to_string(),
        ParsedKey::Backspace => "BackSpace".to_string(),
        ParsedKey::Escape => "Escape".to_string(),
        ParsedKey::Delete => "Delete".to_string(),
        ParsedKey::Home => "Home".to_string(),
        ParsedKey::End => "End".to_string(),
        ParsedKey::PageUp => "Prior".to_string(),
        ParsedKey::PageDown => "Next".to_string(),
        ParsedKey::Up => "Up".to_string(),
        ParsedKey::Down => "Down".to_string(),
        ParsedKey::Left => "Left".to_string(),
        ParsedKey::Right => "Right".to_string(),
        ParsedKey::CapsLock => "Caps_Lock".to_string(),
        ParsedKey::Function(n) => format!("F{n}"),
        ParsedKey::Ctrl => "ctrl".to_string(),
        ParsedKey::Alt => "alt".to_string(),
        ParsedKey::Shift => "shift".to_string(),
        ParsedKey::Meta => "super".to_string(),
        ParsedKey::Char(c) => c.to_string(),
    }
}

/// One `docker exec` step: the program argv plus an optional stdin payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ContainerStep {
    pub argv: Vec<String>,
    pub stdin: Option<Vec<u8>>,
}

fn xdotool(args: &[&str]) -> ContainerStep {
    let mut argv = vec!["xdotool".to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    ContainerStep { argv, stdin: None }
}

fn xdotool_owned(args: Vec<String>) -> ContainerStep {
    let mut argv = vec!["xdotool".to_string()];
    argv.extend(args);
    ContainerStep { argv, stdin: None }
}

/// `true` when every character fits in `xdotool type` (ASCII). Non-ASCII text
/// goes through the clipboard instead (`xclip` + `ctrl+v`).
pub(super) fn is_ascii_text(text: &str) -> bool {
    text.chars().all(|c| (c as u32) < 0x80)
}

/// Parse `xdotool getmouselocation --shell` output (`X=…` / `Y=…` lines).
pub(super) fn parse_xy_shell(stdout: &str) -> Option<(i32, i32)> {
    let mut x = None;
    let mut y = None;
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("X=") {
            x = v.trim().parse().ok();
        } else if let Some(v) = line.strip_prefix("Y=") {
            y = v.trim().parse().ok();
        }
    }
    match (x, y) {
        (Some(x), Some(y)) => Some((x, y)),
        _ => None,
    }
}

fn invalid_input(e: String) -> (ErrorCategory, String) {
    (ErrorCategory::InvalidInput, e)
}

/// Build the ordered `docker exec` steps for one action. `params` must carry
/// already-mapped (absolute virtual-display) coordinates and must have passed
/// [`super::params::validate_action`].
///
/// For click-family actions without explicit coordinates, a trailing
/// `xdotool getmouselocation --shell` step is appended so the caller can
/// reproduce the host path's ` at (x: …, y: …)` suffix.
pub(super) fn build_steps(
    params: &ActionParams,
) -> Result<Vec<ContainerStep>, (ErrorCategory, String)> {
    let mut steps = Vec::new();
    let click_family = matches!(
        params.action.as_str(),
        "click" | "double_click" | "right_click" | "middle_click"
    );

    match params.action.as_str() {
        "move" => {
            let (tx, ty) = (params.x.unwrap(), params.y.unwrap());
            steps.push(xdotool(&["mousemove", &tx.to_string(), &ty.to_string()]));
        }
        "click" => {
            let btn = button_number(parse_button_name(&params.button_str).map_err(invalid_input)?);
            push_move_if_given(params, &mut steps);
            for m in &params.modifier_keys {
                steps.push(xdotool(&["keydown", modifier_keysym(*m)]));
            }
            steps.push(xdotool(&["click", &btn.to_string()]));
            for m in params.modifier_keys.iter().rev() {
                steps.push(xdotool(&["keyup", modifier_keysym(*m)]));
            }
            push_position_query(params, click_family, &mut steps);
        }
        "double_click" => {
            let btn = button_number(parse_button_name(&params.button_str).map_err(invalid_input)?);
            push_move_if_given(params, &mut steps);
            for m in &params.modifier_keys {
                steps.push(xdotool(&["keydown", modifier_keysym(*m)]));
            }
            steps.push(xdotool(&[
                "click",
                "--repeat",
                "2",
                "--delay",
                "80",
                &btn.to_string(),
            ]));
            for m in params.modifier_keys.iter().rev() {
                steps.push(xdotool(&["keyup", modifier_keysym(*m)]));
            }
            push_position_query(params, click_family, &mut steps);
        }
        "right_click" => {
            push_move_if_given(params, &mut steps);
            steps.push(xdotool(&[
                "click",
                &button_number(ButtonName::Right).to_string(),
            ]));
            push_position_query(params, click_family, &mut steps);
        }
        "middle_click" => {
            push_move_if_given(params, &mut steps);
            steps.push(xdotool(&[
                "click",
                &button_number(ButtonName::Middle).to_string(),
            ]));
            push_position_query(params, click_family, &mut steps);
        }
        "mouse_down" => {
            let btn = button_number(parse_button_name(&params.button_str).map_err(invalid_input)?);
            push_move_if_given(params, &mut steps);
            steps.push(xdotool(&["mousedown", &btn.to_string()]));
        }
        "mouse_up" => {
            let btn = button_number(parse_button_name(&params.button_str).map_err(invalid_input)?);
            push_move_if_given(params, &mut steps);
            steps.push(xdotool(&["mouseup", &btn.to_string()]));
        }
        "drag" => {
            let (dest_x, dest_y) = (params.x.unwrap(), params.y.unwrap());
            if let (Some(sx), Some(sy)) = (params.start_x, params.start_y) {
                steps.push(xdotool(&["mousemove", &sx.to_string(), &sy.to_string()]));
            }
            steps.push(xdotool(&["mousedown", "1"]));
            steps.push(xdotool(&[
                "mousemove",
                &dest_x.to_string(),
                &dest_y.to_string(),
            ]));
            steps.push(xdotool(&["mouseup", "1"]));
        }
        "type" => {
            let text = params.text.clone().unwrap();
            if is_ascii_text(&text) {
                steps.push(xdotool(&["type", "--clearmodifiers", "--", &text]));
            } else {
                // Non-ASCII cannot go through `xdotool type` reliably: copy to
                // the clipboard inside the container, then paste.
                steps.push(ContainerStep {
                    argv: vec![
                        "xclip".to_string(),
                        "-selection".to_string(),
                        "clipboard".to_string(),
                    ],
                    stdin: Some(text.clone().into_bytes()),
                });
                steps.push(xdotool(&["key", "--clearmodifiers", "ctrl+v"]));
            }
        }
        "key" => {
            let full_key = params.key_str.clone().unwrap();
            // Mirrors the host path: combo prefixes ("Ctrl+c") merge with the
            // `modifiers` array, deduplicated, first-seen order preserved.
            let parts: Vec<&str> = full_key.split('+').collect();
            let mut all_modifiers: Vec<ParsedModifier> = params.modifier_keys.clone();
            let target_key_str = if parts.len() > 1 {
                for part in &parts[..parts.len() - 1] {
                    let m = parse_modifier_name(part).map_err(invalid_input)?;
                    if !all_modifiers.contains(&m) {
                        all_modifiers.push(m);
                    }
                }
                parts[parts.len() - 1]
            } else {
                full_key.as_str()
            };
            let target = parse_key_name(target_key_str).map_err(invalid_input)?;
            let mut combo: Vec<String> = all_modifiers
                .iter()
                .map(|m| modifier_keysym(*m).to_string())
                .collect();
            combo.push(key_keysym(&target));
            steps.push(xdotool_owned(vec![
                "key".to_string(),
                "--clearmodifiers".to_string(),
                combo.join("+"),
            ]));
        }
        "scroll" => {
            let amount = params.scroll_amount.unwrap();
            let horizontal = params.axis_str.eq_ignore_ascii_case("horizontal");
            let btn = match (horizontal, amount >= 0) {
                (false, true) => 5,  // vertical down
                (false, false) => 4, // vertical up
                (true, true) => 7,   // horizontal right
                (true, false) => 6,  // horizontal left
            };
            steps.push(xdotool(&[
                "click",
                "--repeat",
                &amount.unsigned_abs().to_string(),
                &btn.to_string(),
            ]));
        }
        "cursor_position" => {
            steps.push(xdotool(&["getmouselocation", "--shell"]));
        }
        _ => {
            return Err(invalid_input(format!(
                "Unknown action '{}'.",
                params.action
            )));
        }
    }

    Ok(steps)
}

fn push_move_if_given(params: &ActionParams, steps: &mut Vec<ContainerStep>) {
    if let (Some(tx), Some(ty)) = (params.x, params.y) {
        steps.push(xdotool(&["mousemove", &tx.to_string(), &ty.to_string()]));
    }
}

fn push_position_query(params: &ActionParams, click_family: bool, steps: &mut Vec<ContainerStep>) {
    if click_family && params.x.is_none() {
        steps.push(xdotool(&["getmouselocation", "--shell"]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(action: &str) -> ActionParams {
        ActionParams {
            action: action.to_string(),
            x: None,
            y: None,
            start_x: None,
            start_y: None,
            button_str: "left".to_string(),
            text: None,
            key_str: None,
            scroll_amount: None,
            axis_str: "vertical".to_string(),
            modifier_keys: Vec::new(),
        }
    }

    fn argvs(steps: &[ContainerStep]) -> Vec<Vec<String>> {
        steps.iter().map(|s| s.argv.clone()).collect()
    }

    #[test]
    fn move_builds_mousemove() {
        let mut p = params("move");
        p.x = Some(10);
        p.y = Some(20);
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps),
            vec![vec!["xdotool", "mousemove", "10", "20"]
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()]
        );
    }

    #[test]
    fn click_with_modifiers_orders_keydown_click_keyup() {
        let mut p = params("click");
        p.x = Some(5);
        p.y = Some(6);
        p.modifier_keys = vec![ParsedModifier::Ctrl, ParsedModifier::Shift];
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps),
            vec![
                vec!["xdotool", "mousemove", "5", "6"],
                vec!["xdotool", "keydown", "ctrl"],
                vec!["xdotool", "keydown", "shift"],
                vec!["xdotool", "click", "1"],
                vec!["xdotool", "keyup", "shift"],
                vec!["xdotool", "keyup", "ctrl"],
            ]
            .into_iter()
            .map(|v| v.into_iter().map(String::from).collect::<Vec<_>>())
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn click_without_coordinates_queries_position_last() {
        let p = params("click");
        let steps = build_steps(&p).unwrap();
        let argvs = argvs(&steps);
        assert_eq!(argvs.len(), 2);
        assert_eq!(argvs[1], vec!["xdotool", "getmouselocation", "--shell"]);
    }

    #[test]
    fn right_and_middle_click_use_fixed_buttons() {
        let mut p = params("right_click");
        p.button_str = "left".to_string();
        let steps = build_steps(&p).unwrap();
        assert_eq!(argvs(&steps)[0], vec!["xdotool", "click", "3"]);

        let mut p = params("middle_click");
        p.button_str = "right".to_string();
        let steps = build_steps(&p).unwrap();
        assert_eq!(argvs(&steps)[0], vec!["xdotool", "click", "2"]);
    }

    #[test]
    fn double_click_uses_repeat_and_delay() {
        let mut p = params("double_click");
        p.button_str = "right".to_string();
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps)[0],
            vec!["xdotool", "click", "--repeat", "2", "--delay", "80", "3"]
        );
    }

    #[test]
    fn mouse_down_up_use_button_param() {
        let mut p = params("mouse_down");
        p.button_str = "middle".to_string();
        p.x = Some(1);
        p.y = Some(2);
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps),
            vec![
                vec!["xdotool", "mousemove", "1", "2"],
                vec!["xdotool", "mousedown", "2"],
            ]
            .into_iter()
            .map(|v| v.into_iter().map(String::from).collect::<Vec<_>>())
            .collect::<Vec<_>>()
        );

        let mut p = params("mouse_up");
        p.button_str = "middle".to_string();
        let steps = build_steps(&p).unwrap();
        assert_eq!(argvs(&steps)[0], vec!["xdotool", "mouseup", "2"]);
    }

    #[test]
    fn drag_orders_mousedown_move_mouseup() {
        let mut p = params("drag");
        p.x = Some(100);
        p.y = Some(200);
        p.start_x = Some(10);
        p.start_y = Some(20);
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps),
            vec![
                vec!["xdotool", "mousemove", "10", "20"],
                vec!["xdotool", "mousedown", "1"],
                vec!["xdotool", "mousemove", "100", "200"],
                vec!["xdotool", "mouseup", "1"],
            ]
            .into_iter()
            .map(|v| v.into_iter().map(String::from).collect::<Vec<_>>())
            .collect::<Vec<_>>()
        );

        let mut p = params("drag");
        p.x = Some(100);
        p.y = Some(200);
        let steps = build_steps(&p).unwrap();
        assert_eq!(argvs(&steps).len(), 3); // no start move
    }

    #[test]
    fn type_ascii_uses_xdotool_type() {
        let mut p = params("type");
        p.text = Some("hello world".to_string());
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps),
            vec![
                vec!["xdotool", "type", "--clearmodifiers", "--", "hello world"]
                    .into_iter()
                    .map(String::from)
                    .collect::<Vec<_>>()
            ]
        );
        assert!(steps[0].stdin.is_none());
    }

    #[test]
    fn type_non_ascii_uses_clipboard_then_paste() {
        let mut p = params("type");
        p.text = Some("안녕".to_string());
        let steps = build_steps(&p).unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].argv, vec!["xclip", "-selection", "clipboard"]);
        assert_eq!(steps[0].stdin.as_deref(), Some("안녕".as_bytes()));
        assert_eq!(
            steps[1].argv,
            vec!["xdotool", "key", "--clearmodifiers", "ctrl+v"]
        );
    }

    #[test]
    fn key_single_and_combo() {
        let mut p = params("key");
        p.key_str = Some("Return".to_string());
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps)[0],
            vec!["xdotool", "key", "--clearmodifiers", "Return"]
        );

        let mut p = params("key");
        p.key_str = Some("Ctrl+Shift+v".to_string());
        p.modifier_keys = vec![ParsedModifier::Alt];
        let steps = build_steps(&p).unwrap();
        // modifiers array first, combo prefixes appended, deduplicated
        assert_eq!(
            argvs(&steps)[0],
            vec!["xdotool", "key", "--clearmodifiers", "alt+ctrl+shift+v"]
        );
    }

    #[test]
    fn key_dedups_modifier_with_array() {
        let mut p = params("key");
        p.key_str = Some("ctrl+c".to_string());
        p.modifier_keys = vec![ParsedModifier::Ctrl];
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps)[0],
            vec!["xdotool", "key", "--clearmodifiers", "ctrl+c"]
        );
    }

    #[test]
    fn scroll_sign_maps_to_x11_buttons() {
        let mut p = params("scroll");
        p.scroll_amount = Some(3);
        assert_eq!(
            argvs(&build_steps(&p).unwrap())[0],
            vec!["xdotool", "click", "--repeat", "3", "5"]
        );

        let mut p = params("scroll");
        p.scroll_amount = Some(-2);
        assert_eq!(
            argvs(&build_steps(&p).unwrap())[0],
            vec!["xdotool", "click", "--repeat", "2", "4"]
        );

        let mut p = params("scroll");
        p.scroll_amount = Some(1);
        p.axis_str = "horizontal".to_string();
        assert_eq!(
            argvs(&build_steps(&p).unwrap())[0],
            vec!["xdotool", "click", "--repeat", "1", "7"]
        );

        let mut p = params("scroll");
        p.scroll_amount = Some(-1);
        p.axis_str = "horizontal".to_string();
        assert_eq!(
            argvs(&build_steps(&p).unwrap())[0],
            vec!["xdotool", "click", "--repeat", "1", "6"]
        );
    }

    #[test]
    fn cursor_position_queries_location() {
        let p = params("cursor_position");
        let steps = build_steps(&p).unwrap();
        assert_eq!(
            argvs(&steps)[0],
            vec!["xdotool", "getmouselocation", "--shell"]
        );
    }

    #[test]
    fn invalid_button_is_invalid_input() {
        let mut p = params("click");
        p.button_str = "side".to_string();
        let err = build_steps(&p).unwrap_err();
        assert_eq!(err.0, ErrorCategory::InvalidInput);
        assert!(err.1.contains("side"));
    }

    #[test]
    fn keysym_table_matches_x11_names() {
        assert_eq!(modifier_keysym(ParsedModifier::Meta), "super");
        assert_eq!(key_keysym(&ParsedKey::PageUp), "Prior");
        assert_eq!(key_keysym(&ParsedKey::PageDown), "Next");
        assert_eq!(key_keysym(&ParsedKey::Backspace), "BackSpace");
        assert_eq!(key_keysym(&ParsedKey::CapsLock), "Caps_Lock");
        assert_eq!(key_keysym(&ParsedKey::Function(7)), "F7");
        assert_eq!(key_keysym(&ParsedKey::Char('q')), "q");
        assert_eq!(button_number(ButtonName::Left), 1);
        assert_eq!(button_number(ButtonName::Middle), 2);
        assert_eq!(button_number(ButtonName::Right), 3);
    }

    #[test]
    fn parse_xy_shell_reads_x_y_lines() {
        let out = "SCREEN:0\nWINDOW:0\nX=123\nY=456\n";
        assert_eq!(parse_xy_shell(out), Some((123, 456)));
        assert_eq!(parse_xy_shell("X=1\n"), None);
        assert_eq!(parse_xy_shell("garbage"), None);
    }
}
