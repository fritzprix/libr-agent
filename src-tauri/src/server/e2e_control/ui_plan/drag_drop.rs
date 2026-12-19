//! Drag-and-drop planning (#3605): `ui/drag-drop` body validation and the
//! Tauri runtime event names/payloads the frontend `onDragDropEvent`
//! wrapper expects. Pure functions, directly unit-testable.

use serde::Deserialize;
use serde_json::{json, Value};
use warp::http::StatusCode;
/// #3605: `ui/drag-drop` body. The snapshot runner synthesizes Tauri
/// drag-drop events because `DnDContext` only receives them from the OS via
/// `webview.onDragDropEvent` (src/context/DnDContext.tsx:134) — a DOM
/// DragEvent never populates `payload.paths`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DragDropBody {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub paths: Vec<String>,
    pub x: Option<i32>,
    pub y: Option<i32>,
}

#[derive(Debug, PartialEq)]
pub struct DragDropPlan {
    pub kind: String,
    pub paths: Vec<String>,
    pub x: i32,
    pub y: i32,
}

/// Kinds whose payload must carry at least one path. `over` rides on the
/// paths `enter` already registered in the frontend.
pub const DRAG_PATH_KINDS: [&str; 2] = ["enter", "drop"];

/// Validate and normalize a `ui/drag-drop` body (#3605).
pub fn plan_drag_drop(body: &DragDropBody) -> Result<DragDropPlan, (StatusCode, String)> {
    let kind = body.kind.trim().to_ascii_lowercase();
    if !["enter", "over", "leave", "drop"].contains(&kind.as_str()) {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("unknown drag type '{kind}'; supported: enter, over, leave, drop"),
        ));
    }
    if body.x.is_some() ^ body.y.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "x and y must be provided together".to_string(),
        ));
    }
    if DRAG_PATH_KINDS.contains(&kind.as_str())
        && body.paths.iter().all(|path| path.trim().is_empty())
    {
        return Err((
            StatusCode::BAD_REQUEST,
            format!("drag '{kind}' requires at least one path"),
        ));
    }
    Ok(DragDropPlan {
        kind,
        paths: body.paths.clone(),
        x: body.x.unwrap_or(0),
        y: body.y.unwrap_or(0),
    })
}

/// The Tauri runtime event name carrying each drag kind (#3605).
///
/// `webview.onDragDropEvent` (`@tauri-apps/api/webview.js`) subscribes to four
/// distinct events — `tauri://drag-enter`, `tauri://drag-over`,
/// `tauri://drag-drop`, `tauri://drag-leave` — and re-tags each with a fixed
/// `type`. Emitting a single `tauri://drag-drop` for every kind made the JS
/// wrapper re-tag `enter`/`over` as `drop`, so the composer hover state
/// (`data-drag-state`) was never set and the drop-hint screens timed out.
pub fn drag_event_name(kind: &str) -> &'static str {
    match kind {
        "enter" => "tauri://drag-enter",
        "over" => "tauri://drag-over",
        "drop" => "tauri://drag-drop",
        // `plan_drag_drop` validated the kind; "leave" is the remaining case.
        _ => "tauri://drag-leave",
    }
}

/// The payload each Tauri drag runtime event must carry (#3605).
///
/// The JS wrapper reads `paths` and `position` from the raw payload:
/// enter/drop use both, over uses only `position`, and the leave wrapper
/// ignores the payload entirely.
pub fn drag_event_payload(kind: &str, x: i32, y: i32, paths: &[String]) -> Value {
    let position = json!({ "x": x, "y": y });
    match kind {
        "enter" | "drop" => json!({ "position": position, "paths": paths }),
        _ => json!({ "position": position }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_drag_drop_validates_kinds_paths_and_coordinates() {
        // #3605: enter/drop carry paths; over/leave do not.
        let plan = plan_drag_drop(&DragDropBody {
            kind: "ENTER".to_string(),
            paths: vec!["/tmp/a.zip".to_string()],
            x: Some(10),
            y: Some(20),
        })
        .unwrap();
        assert_eq!(
            plan,
            DragDropPlan {
                kind: "enter".to_string(),
                paths: vec!["/tmp/a.zip".to_string()],
                x: 10,
                y: 20,
            }
        );

        let over = plan_drag_drop(&DragDropBody {
            kind: "over".to_string(),
            paths: vec![],
            x: None,
            y: None,
        })
        .unwrap();
        assert_eq!(over.kind, "over");
        assert_eq!((over.x, over.y), (0, 0));

        let bad_kind = plan_drag_drop(&DragDropBody {
            kind: "hover".to_string(),
            paths: vec![],
            x: None,
            y: None,
        })
        .unwrap_err();
        assert!(bad_kind.1.contains("unknown drag type"));

        let no_paths = plan_drag_drop(&DragDropBody {
            kind: "drop".to_string(),
            paths: vec![],
            x: None,
            y: None,
        })
        .unwrap_err();
        assert!(no_paths.1.contains("at least one path"));

        let lone_axis = plan_drag_drop(&DragDropBody {
            kind: "leave".to_string(),
            paths: vec![],
            x: Some(1),
            y: None,
        })
        .unwrap_err();
        assert!(lone_axis.1.contains("x and y"));
    }

    #[test]
    fn drag_event_helpers_map_kinds_to_runtime_events_and_payloads() {
        // #3605 CI fix: the JS onDragDropEvent wrapper subscribes to four
        // distinct `tauri://drag-*` events and re-tags each with a fixed
        // type, so the route must emit per-kind event names with the
        // matching payload shape.
        assert_eq!(drag_event_name("enter"), "tauri://drag-enter");
        assert_eq!(drag_event_name("over"), "tauri://drag-over");
        assert_eq!(drag_event_name("drop"), "tauri://drag-drop");
        assert_eq!(drag_event_name("leave"), "tauri://drag-leave");

        let paths = vec!["/tmp/a.zip".to_string()];
        assert_eq!(
            drag_event_payload("enter", 10, 20, &paths),
            json!({ "position": { "x": 10, "y": 20 }, "paths": ["/tmp/a.zip"] })
        );
        assert_eq!(
            drag_event_payload("over", 10, 20, &paths),
            json!({ "position": { "x": 10, "y": 20 } })
        );
        assert_eq!(
            drag_event_payload("drop", 10, 20, &paths),
            json!({ "position": { "x": 10, "y": 20 }, "paths": ["/tmp/a.zip"] })
        );
        assert_eq!(
            drag_event_payload("leave", 0, 0, &[]),
            json!({ "position": { "x": 0, "y": 0 } })
        );
    }
}
