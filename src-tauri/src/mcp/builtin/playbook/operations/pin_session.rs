use crate::mcp::builtin::error_guidance::{invalid_input_error, operation_failed_error, ToolGroup};
use crate::mcp::types::MCPResult;
use crate::repositories::SessionRepository;
use crate::utils::session_id::{
    resolve_session_id_among, should_try_legacy_session_resolve, SessionIdResolve,
};

use super::super::types::{TargetSessionConfig, TargetSessionMode};

/// Resolve pin sessionId to storage id (exact, then legacy short/prefix fallback).
async fn canonicalize_pin_session_id(session_ref: &str) -> Result<String, MCPResult> {
    let session_ref = session_ref.trim();
    if session_ref.is_empty() {
        return Err(invalid_input_error(
            "defaultTargetSession.mode 'pin' requires a non-empty sessionId",
            ToolGroup::Playbook,
        ));
    }

    let repo = crate::get_session_repository();
    match repo.get_session(session_ref).await {
        Ok(Some(_)) => return Ok(session_ref.to_string()),
        Ok(None) => {}
        Err(e) => {
            return Err(operation_failed_error(
                "resolvePinnedSession",
                &format!("Failed to look up session '{session_ref}': {e}"),
                vec!["Retry once the session repository is available".to_string()],
                ToolGroup::Playbook,
            ))
        }
    }

    if !should_try_legacy_session_resolve(session_ref) {
        return Err(invalid_input_error(
            &format!(
                "Pinned session '{session_ref}' was not found. Use the exact session id from the current session context."
            ),
            ToolGroup::Playbook,
        ));
    }

    let session_ids = match repo.get_all_session_ids().await {
        Ok(ids) => ids,
        Err(e) => {
            return Err(operation_failed_error(
                "resolvePinnedSession",
                &format!("Failed to list sessions while resolving '{session_ref}': {e}"),
                vec!["Retry once the session repository is available".to_string()],
                ToolGroup::Playbook,
            ))
        }
    };

    let candidate_ids: Vec<&str> = session_ids.iter().map(|s| s.as_str()).collect();
    match resolve_session_id_among(candidate_ids, session_ref) {
        SessionIdResolve::Unique(resolved) => Ok(resolved.to_string()),
        SessionIdResolve::Missing => Err(invalid_input_error(
            &format!(
                "Pinned session '{session_ref}' was not found. Use the exact session id from the current session context."
            ),
            ToolGroup::Playbook,
        )),
        SessionIdResolve::Ambiguous(count) => Err(invalid_input_error(
            &format!(
                "Pinned session reference '{session_ref}' is ambiguous among {count} sessions. \
                 Retry with the exact storage session id."
            ),
            ToolGroup::Playbook,
        )),
    }
}

pub(super) async fn canonicalize_default_target_session(
    mut cfg: TargetSessionConfig,
    caller_session_id: Option<&str>,
) -> Result<TargetSessionConfig, MCPResult> {
    if cfg.mode != TargetSessionMode::Pin {
        return Ok(cfg);
    }
    if cfg.pinned_session_id().is_none() {
        let Some(caller) = caller_session_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(invalid_input_error(
                "defaultTargetSession.mode 'pin' requires sessionId (or call from a session so the caller id can be used)",
                ToolGroup::Playbook,
            ));
        };
        cfg.session_id = Some(caller.to_string());
    }
    let session_ref = cfg
        .pinned_session_id()
        .expect("pin sessionId set above")
        .to_string();
    let storage_id = canonicalize_pin_session_id(&session_ref).await?;
    Ok(TargetSessionConfig {
        mode: TargetSessionMode::Pin,
        session_id: Some(storage_id),
    })
}
