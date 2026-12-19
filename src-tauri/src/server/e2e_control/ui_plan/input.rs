//! Input planning (#2902): target resolution, action validation, and
//! `desktop` argument building for `ui/input` requests. Pure functions,
//! directly unit-testable.

use serde::Deserialize;
use serde_json::{json, Value};
use warp::http::StatusCode;
/// Where an input action should land.
#[derive(Debug, Clone, PartialEq)]
pub enum InputTarget {
    /// Resolve an element through the frontend bridge.
    Element {
        selector: Option<String>,
        test_id: Option<String>,
    },
    /// Window-viewport coordinates (fallback targeting per the issue).
    Viewport { x: i32, y: i32 },
    /// The focused element in this window — only allowed for actions that do
    /// not need a pointer coordinate (`type`, `key`).
    Cursor,
}

/// A validated `ui/input` request, ready to be turned into `desktop` tool
/// arguments.
#[derive(Debug, PartialEq)]
pub struct InputPlan {
    pub action: String,
    pub target: InputTarget,
    pub text: Option<String>,
    pub key: Option<String>,
    pub modifiers: Vec<String>,
    pub scroll_amount: Option<i32>,
    pub axis: Option<String>,
    pub button: Option<String>,
    pub force_states: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputBody {
    pub action: String,
    pub selector: Option<String>,
    pub test_id: Option<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub text: Option<String>,
    pub key: Option<String>,
    #[serde(default)]
    pub modifiers: Vec<String>,
    pub scroll_amount: Option<i32>,
    pub axis: Option<String>,
    pub button: Option<String>,
    /// #3596: pseudo-states to force on the element target (`hover`,
    /// `focus-visible`, or `none` to clear). Synthetic DOM events cannot
    /// trigger CSS `:hover` / `:focus-visible`, so the bridge paints them
    /// from derived CSS rules instead.
    #[serde(default)]
    pub force_states: Vec<String>,
}

/// Actions that drive the pointer and therefore need a target (#2902 G1.2:
/// `drag` is intentionally omitted because single-target `ui/input` does not
/// carry drag start/end pairs).
pub const POINTER_ACTIONS: [&str; 5] = [
    "click",
    "double_click",
    "right_click",
    "middle_click",
    "move",
];
/// Actions that need no pointer coordinate because the focused window
/// receives them (`type`/`key` go to the focused window). `scroll` is NOT
/// here: a wheel event lands on the window under the **pointer**, not the
/// focused one, so it must carry a verifiable target point (#2902 G2.1).
pub const NO_TARGET_ACTIONS: [&str; 2] = ["type", "key"];

/// Pseudo-states a `forceStates` input step may force on its element target
/// (#3596). `none` clears every forced state from the page.
pub const FORCE_STATES: [&str; 3] = ["hover", "focus-visible", "none"];

/// Validate and normalize a `ui/input` body. `hover` maps to `move` (the
/// desktop handler has no separate hover). Pointer actions and `scroll` must
/// target an element or explicit window coordinates — never the free cursor
/// — so input always lands inside this instance's window.
pub fn plan_input(body: &InputBody) -> Result<InputPlan, (StatusCode, String)> {
    let action = match body.action.trim().to_ascii_lowercase().as_str() {
        "hover" => "move".to_string(),
        other => other.to_string(),
    };
    let known = POINTER_ACTIONS.contains(&action.as_str())
        || NO_TARGET_ACTIONS.contains(&action.as_str())
        || action == "scroll";
    if !known {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "unknown action '{action}'; supported: click, double_click, right_click, middle_click, move, hover, type, key, scroll"
            ),
        ));
    }

    let has_element = body
        .selector
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || body
            .test_id
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty());
    let has_viewport = body.x.is_some() && body.y.is_some();
    if (body.x.is_some() ^ body.y.is_some()) && !has_element {
        return Err((
            StatusCode::BAD_REQUEST,
            "x and y must be provided together".to_string(),
        ));
    }

    let target = if has_element {
        InputTarget::Element {
            selector: body
                .selector
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            test_id: body
                .test_id
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string),
        }
    } else if has_viewport {
        InputTarget::Viewport {
            x: body.x.unwrap(),
            y: body.y.unwrap(),
        }
    } else if POINTER_ACTIONS.contains(&action.as_str()) || action == "scroll" {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "action '{action}' needs a target: selector, testId, or x/y window coordinates"
            ),
        ));
    } else {
        InputTarget::Cursor
    };

    if action == "type" && body.text.as_deref().unwrap_or("").is_empty() {
        return Err((StatusCode::BAD_REQUEST, "type requires text".to_string()));
    }
    if action == "key" && body.key.as_deref().unwrap_or("").is_empty() {
        return Err((StatusCode::BAD_REQUEST, "key requires key".to_string()));
    }
    if action == "scroll" && body.scroll_amount.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "scroll requires scrollAmount".to_string(),
        ));
    }

    for state in &body.force_states {
        if !FORCE_STATES.contains(&state.as_str()) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("unknown forceState '{state}'; supported: hover, focus-visible, none"),
            ));
        }
    }
    if !matches!(target, InputTarget::Element { .. })
        && body.force_states.iter().any(|state| state != "none")
    {
        return Err((
            StatusCode::BAD_REQUEST,
            "forceStates requires an element target: selector or testId".to_string(),
        ));
    }

    Ok(InputPlan {
        action,
        target,
        text: body.text.clone(),
        key: body.key.clone(),
        modifiers: body.modifiers.clone(),
        scroll_amount: body.scroll_amount,
        axis: body.axis.clone(),
        button: body.button.clone(),
        force_states: body.force_states.clone(),
    })
}

/// Build the argument object for the reused `desktop__computerControl`
/// handler.
pub fn desktop_args(plan: &InputPlan, absolute: Option<(i32, i32)>) -> Value {
    let mut args = json!({ "action": &plan.action });
    if let Some((x, y)) = absolute {
        args["x"] = json!(x);
        args["y"] = json!(y);
    }
    if let Some(text) = &plan.text {
        args["text"] = json!(text);
    }
    if let Some(key) = &plan.key {
        args["key"] = json!(key);
    }
    if !plan.modifiers.is_empty() {
        args["modifiers"] = json!(&plan.modifiers);
    }
    if let Some(amount) = plan.scroll_amount {
        args["scroll_amount"] = json!(amount);
    }
    if let Some(axis) = &plan.axis {
        args["axis"] = json!(axis);
    }
    if let Some(button) = &plan.button {
        args["button"] = json!(button);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::super::{verify_window_input_safety, ZOrderedWindowFact};
    use super::*;

    fn body(action: &str) -> InputBody {
        InputBody {
            action: action.to_string(),
            selector: None,
            test_id: None,
            x: None,
            y: None,
            text: None,
            key: None,
            modifiers: vec![],
            scroll_amount: None,
            axis: None,
            button: None,
            force_states: vec![],
        }
    }

    #[test]
    fn plan_input_force_states_validate_values_and_require_element_target() {
        // #3596: forceStates rides on element-target inputs.
        let mut b = body("hover");
        b.selector = Some("[data-testid=\"panel-resize-handle\"]".to_string());
        b.force_states = vec!["hover".to_string()];
        let plan = plan_input(&b).unwrap();
        assert_eq!(plan.force_states, vec!["hover".to_string()]);

        let mut bad = body("hover");
        bad.selector = Some("button".to_string());
        bad.force_states = vec!["active".to_string()];
        assert!(plan_input(&bad)
            .unwrap_err()
            .1
            .contains("unknown forceState"));

        let mut viewport = body("hover");
        viewport.x = Some(10);
        viewport.y = Some(20);
        viewport.force_states = vec!["focus-visible".to_string()];
        assert!(plan_input(&viewport)
            .unwrap_err()
            .1
            .contains("element target"));
    }

    #[test]
    fn plan_input_requires_a_target_for_pointer_actions_and_rejects_drag() {
        let error = plan_input(&body("click")).unwrap_err();
        assert_eq!(error.0, StatusCode::BAD_REQUEST);
        assert!(error.1.contains("needs a target"));

        // #2902 G2.1: a target-less scroll would land the wheel event in
        // whatever window sits under the user's pointer — refuse it.
        let mut scroll = body("scroll");
        scroll.scroll_amount = Some(5);
        let scroll_err = plan_input(&scroll).unwrap_err();
        assert_eq!(scroll_err.0, StatusCode::BAD_REQUEST);
        assert!(scroll_err.1.contains("needs a target"));

        let mut drag = body("drag");
        drag.x = Some(10);
        drag.y = Some(20);
        let drag_err = plan_input(&drag).unwrap_err();
        assert_eq!(drag_err.0, StatusCode::BAD_REQUEST);
        assert!(drag_err.1.contains("unknown action 'drag'"));
    }

    #[test]
    fn plan_input_maps_hover_to_move_and_accepts_coordinates() {
        let mut b = body("hover");
        b.x = Some(10);
        b.y = Some(20);
        let plan = plan_input(&b).unwrap();
        assert_eq!(plan.action, "move");
        assert_eq!(plan.target, InputTarget::Viewport { x: 10, y: 20 });
    }

    #[test]
    fn plan_input_element_target_beats_viewport() {
        let mut b = body("click");
        b.selector = Some("button[role=tab]".to_string());
        b.x = Some(1);
        b.y = Some(2);
        let plan = plan_input(&b).unwrap();
        assert_eq!(
            plan.target,
            InputTarget::Element {
                selector: Some("button[role=tab]".to_string()),
                test_id: None
            }
        );
    }

    #[test]
    fn plan_input_validates_action_payloads() {
        assert!(plan_input(&body("type")).unwrap_err().1.contains("text"));
        assert!(plan_input(&body("key")).unwrap_err().1.contains("key"));
        let mut scroll = body("scroll");
        scroll.x = Some(10);
        scroll.y = Some(20);
        assert!(plan_input(&scroll).unwrap_err().1.contains("scrollAmount"));
        assert!(plan_input(&body("telekinesis")).is_err());
        let mut b = body("type");
        b.text = Some("dummy-token-abcd".to_string());
        assert_eq!(plan_input(&b).unwrap().target, InputTarget::Cursor);
    }

    #[test]
    fn plan_input_scroll_targets_viewport_and_occluded_point_is_refused() {
        // #2902 G2.1: a viewport scroll carries a target point into
        // `verify_window_input_safety`, so a foreign window covering the
        // point refuses the wheel event (409) like any pointer action.
        let mut b = body("scroll");
        b.x = Some(50);
        b.y = Some(40);
        b.scroll_amount = Some(-3);
        let plan = plan_input(&b).unwrap();
        assert_eq!(plan.target, InputTarget::Viewport { x: 50, y: 40 });

        let own_window = ZOrderedWindowFact {
            id: 10,
            pid: 42,
            minimized: false,
            x: 0,
            y: 0,
            width: 800,
            height: 600,
        };
        let foreign_overlay = ZOrderedWindowFact {
            id: 99,
            pid: 999,
            minimized: false,
            x: 20,
            y: 20,
            width: 200,
            height: 200,
        };
        let err = verify_window_input_safety(
            true,
            &[foreign_overlay, own_window.clone()],
            42,
            Some((50, 40)),
        )
        .unwrap_err();
        assert_eq!(err.0, StatusCode::CONFLICT);
        assert!(err.1.contains("occluded by topmost window 99"));

        // Same scroll over the own window alone is allowed.
        assert!(
            verify_window_input_safety(true, &[own_window], 42, Some((50, 40))).is_ok(),
            "scroll over own window must pass safety"
        );
    }

    #[test]
    fn desktop_args_carry_plan_fields() {
        let mut b = body("scroll");
        b.x = Some(10);
        b.y = Some(20);
        b.scroll_amount = Some(-3);
        b.axis = Some("vertical".to_string());
        let plan = plan_input(&b).unwrap();
        let args = desktop_args(&plan, Some((400, 300)));
        assert_eq!(args["action"], "scroll");
        assert_eq!(args["x"], 400);
        assert_eq!(args["scroll_amount"], -3);
        assert_eq!(args["axis"], "vertical");
        assert!(args.get("text").is_none());
    }
}
