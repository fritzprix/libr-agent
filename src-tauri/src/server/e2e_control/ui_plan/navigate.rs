//! `ui/navigate` request planning for the debug E2E UI control plane (#2902).
//!
//! Validates a router path and a panel name, enforces the mutual exclusion
//! between `path` and `sessionId`, and returns the plan the handler runs.

use serde::Deserialize;
use warp::http::StatusCode;
/// Validate a `ui/navigate` path: same-origin router path only.
pub fn plan_navigate_path(raw: &str) -> Result<String, (StatusCode, String)> {
    let path = raw.trim();
    if path.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            "path must not be empty".to_string(),
        ));
    }
    if !path.starts_with('/') || path.starts_with("//") {
        return Err((
            StatusCode::BAD_REQUEST,
            "path must be an absolute router path starting with a single '/'".to_string(),
        ));
    }
    if path.chars().any(|c| c.is_control() || c == ' ') {
        return Err((
            StatusCode::BAD_REQUEST,
            "path must not contain spaces or control characters".to_string(),
        ));
    }
    Ok(path.to_string())
}

/// Validate a `ui/navigate` panel name (`workspace`, `processes`, `planning`, or `close`).
pub fn plan_panel_name(raw: &str) -> Result<String, (StatusCode, String)> {
    let panel = raw.trim().to_ascii_lowercase();
    match panel.as_str() {
        "workspace" | "processes" | "planning" | "close" => Ok(panel),
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!("unknown panel '{raw}'; supported: workspace, processes, planning, close"),
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NavigateBody {
    pub path: Option<String>,
    pub session_id: Option<String>,
    pub panel: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NavigatePlan {
    pub path: Option<String>,
    pub session_ref: Option<String>,
    pub panel: Option<String>,
}

/// Validate a `ui/navigate` body: at least one of `path`, `sessionId`, or
/// `panel` must be given, and `path` and `sessionId` are mutually exclusive.
pub fn plan_navigate(body: &NavigateBody) -> Result<NavigatePlan, (StatusCode, String)> {
    let path = match body.path.as_deref() {
        Some(raw) => Some(plan_navigate_path(raw)?),
        None => None,
    };
    let session_ref = body
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if path.is_some() && session_ref.is_some() {
        return Err((
            StatusCode::BAD_REQUEST,
            "provide either path or sessionId, not both".to_string(),
        ));
    }
    let panel = match body.panel.as_deref() {
        Some(raw) => Some(plan_panel_name(raw)?),
        None => None,
    };
    if path.is_none() && session_ref.is_none() && panel.is_none() {
        return Err((
            StatusCode::BAD_REQUEST,
            "provide path, sessionId, and/or panel".to_string(),
        ));
    }
    Ok(NavigatePlan {
        path,
        session_ref,
        panel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigate_path_rejects_absolute_urls_and_garbage() {
        assert_eq!(plan_navigate_path("/chat").unwrap(), "/chat");
        assert_eq!(plan_navigate_path("  /settings  ").unwrap(), "/settings");
        assert!(plan_navigate_path("").is_err());
        assert!(plan_navigate_path("chat").is_err());
        assert!(plan_navigate_path("//evil.example.com").is_err());
        assert!(plan_navigate_path("https://evil.example.com/").is_err());
        assert!(plan_navigate_path("/has space").is_err());
    }

    #[test]
    fn plan_navigate_accepts_path_session_or_panel_and_rejects_invalid_combos() {
        assert_eq!(
            plan_navigate(&NavigateBody {
                path: Some("/settings".to_string()),
                session_id: None,
                panel: None,
            })
            .unwrap(),
            NavigatePlan {
                path: Some("/settings".to_string()),
                session_ref: None,
                panel: None,
            }
        );
        assert_eq!(
            plan_navigate(&NavigateBody {
                path: None,
                session_id: Some("sess-1".to_string()),
                panel: Some("Planning".to_string()),
            })
            .unwrap(),
            NavigatePlan {
                path: None,
                session_ref: Some("sess-1".to_string()),
                panel: Some("planning".to_string()),
            }
        );
        assert!(plan_navigate(&NavigateBody {
            path: None,
            session_id: None,
            panel: None,
        })
        .is_err());
        assert!(plan_navigate(&NavigateBody {
            path: Some("/agent".to_string()),
            session_id: Some("sess-1".to_string()),
            panel: None,
        })
        .is_err());
        assert!(plan_navigate(&NavigateBody {
            path: None,
            session_id: None,
            panel: Some("nonexistent".to_string()),
        })
        .is_err());
    }
}
