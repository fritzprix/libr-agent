use super::AgentSessionManager;
use crate::agent::events::AgentEventDispatcher;
use crate::agent::state::{AgentSession, PendingApprovalData, PendingApprovalKind};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Read-only summary of a pending tool approval exposed by `GET /api/sessions/:id`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PendingApprovalSummary {
    pub tool_call_id: String,
    pub tool_name: String,
    pub reason: String,
    pub command_preview: String,
    pub approval_kind: PendingApprovalKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

pub async fn list_pending_approvals_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    session_id: &str,
) -> Vec<PendingApprovalSummary> {
    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return Vec::new();
    };
    let approvals = session.pending_approvals.read().await;
    let mut items: Vec<PendingApprovalSummary> = approvals
        .iter()
        .map(|(tool_call_id, data)| PendingApprovalSummary {
            tool_call_id: tool_call_id.clone(),
            tool_name: data.tool_name.clone(),
            reason: data.description.clone().unwrap_or_else(|| {
                crate::agent::tool_approvals::build_channel_permission_description(
                    &data.tool_name,
                    &data.arguments,
                )
            }),
            command_preview: data.input_preview.clone().unwrap_or_else(|| {
                crate::agent::tool_approvals::build_channel_permission_input_preview(
                    &data.arguments,
                )
            }),
            approval_kind: data.approval_kind,
            request_id: data.request_id.clone(),
        })
        .collect();
    items.sort_by(|a, b| a.tool_call_id.cmp(&b.tool_call_id));
    items
}

/// Count of pending tool approvals per active session.
///
/// The notification bell keeps its pending-approval counts in frontend state,
/// which drops updates for sessions that are not in the loaded lists yet (#2971).
/// The backend map is the authoritative source: an inactive session cannot hold
/// pending approvals, so omitting it means zero.
pub async fn pending_approval_counts_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
) -> HashMap<String, usize> {
    let active = active_sessions.read().await;
    let mut counts = HashMap::new();
    for (session_id, session) in active.iter() {
        let count = session.pending_approvals.read().await.len();
        if count > 0 {
            counts.insert(session_id.clone(), count);
        }
    }
    counts
}

/// Re-emit pending tool-approval (and channel-permission) events after resume
/// so the frontend can rehydrate approval UI for an already-active session.
pub(crate) async fn reemit_pending_approvals_on_resume(
    manager: &AgentSessionManager,
    session_id: &str,
) {
    let pending_events = {
        let mut evs = Vec::new();
        let active = manager.active_sessions.read().await;
        if let Some(session) = active.get(session_id) {
            let approvals = session.pending_approvals.read().await;
            for (tool_call_id, data) in approvals.iter() {
                evs.push(
                    crate::agent::events::AgentEvent::ToolExecutionRequiresApproval {
                        session_id: session_id.to_string(),
                        tool_call_id: tool_call_id.clone(),
                        tool_name: data.tool_name.clone(),
                        arguments: data.arguments.clone(),
                        approval_kind: data.approval_kind,
                        request_id: data.request_id.clone(),
                        description: data.description.clone(),
                        input_preview: data.input_preview.clone(),
                    },
                );
                if let Some(request_id) = &data.request_id {
                    evs.push(crate::agent::events::AgentEvent::ChannelPermissionRequest {
                        session_id: session_id.to_string(),
                        request_id: request_id.clone(),
                        tool_call_id: tool_call_id.clone(),
                        tool_name: data.tool_name.clone(),
                        approval_kind: data.approval_kind,
                        description: data.description.clone().unwrap_or_else(|| {
                            crate::agent::tool_approvals::build_channel_permission_description(
                                &data.tool_name,
                                &data.arguments,
                            )
                        }),
                        input_preview: data.input_preview.clone().unwrap_or_else(|| {
                            crate::agent::tool_approvals::build_channel_permission_input_preview(
                                &data.arguments,
                            )
                        }),
                    });
                }
            }
        }
        evs
    };

    for event in pending_events {
        if let Err(e) = manager.events.emit_agent_event(event) {
            log::error!("Failed to re-emit pending approval event on resume: {}", e);
        }
    }
}

fn complete_resolved_approval(
    dispatcher: Option<&dyn AgentEventDispatcher>,
    session_id: &str,
    tool_call_id: String,
    approved: bool,
    data: PendingApprovalData,
) {
    let _ = data.sender.send(approved);
    if let Some(dispatcher) = dispatcher {
        let event = crate::agent::events::AgentEvent::ToolExecutionApprovalResolved {
            session_id: session_id.to_string(),
            tool_call_id,
            approved,
        };
        if let Err(error) = dispatcher.emit_agent_event(event) {
            log::error!(
                "Failed to emit ToolExecutionApprovalResolved event: {}",
                error
            );
        }
    }
}

pub(crate) async fn resolve_pending_tool_approval_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    session_id: &str,
    tool_call_id: &str,
    approved: bool,
) -> Result<Option<Option<String>>, String> {
    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return Err(format!("Session not found: {}", session_id));
    };

    let mut approvals = session.pending_approvals.write().await;
    let Some(data) = approvals.remove(tool_call_id) else {
        return Ok(None);
    };
    let request_id = data.request_id.clone();
    drop(approvals);
    drop(active);

    complete_resolved_approval(
        dispatcher.as_deref(),
        session_id,
        tool_call_id.to_string(),
        approved,
        data,
    );
    Ok(Some(request_id))
}

pub async fn respond_tool_approval_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    session_id: &str,
    tool_call_id: &str,
    approved: bool,
) -> Result<Option<String>, String> {
    if let Some(request_id) = resolve_pending_tool_approval_in(
        active_sessions,
        dispatcher,
        session_id,
        tool_call_id,
        approved,
    )
    .await?
    {
        return Ok(request_id);
    }

    Err(format!(
        "Pending approval not found for tool call: {}",
        tool_call_id
    ))
}

pub async fn respond_tool_approval(
    manager: &AgentSessionManager,
    session_id: &str,
    tool_call_id: &str,
    approved: bool,
) -> Result<(), String> {
    respond_tool_approval_in(
        &manager.active_sessions,
        Some(manager.event_dispatcher()),
        session_id,
        tool_call_id,
        approved,
    )
    .await
    .map(|_| ())
}

pub async fn respond_channel_permission_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    session_id: &str,
    request_id: &str,
    approved: bool,
) -> Result<String, String> {
    let active = active_sessions.read().await;
    let Some(session) = active.get(session_id) else {
        return Err(format!("Session not found: {}", session_id));
    };

    let matching_tool_call_id = {
        let approvals = session.pending_approvals.read().await;
        crate::agent::tool_approvals::find_pending_approval_tool_call_id(&approvals, request_id)
    };

    drop(active);

    let tool_call_id = matching_tool_call_id.ok_or_else(|| {
        format!(
            "Pending approval not found for request_id: {} in session {}",
            request_id, session_id
        )
    })?;

    respond_tool_approval_in(
        active_sessions,
        dispatcher,
        session_id,
        &tool_call_id,
        approved,
    )
    .await?;

    Ok(tool_call_id)
}

pub async fn respond_channel_permission(
    manager: &AgentSessionManager,
    session_id: &str,
    request_id: &str,
    approved: bool,
) -> Result<String, String> {
    respond_channel_permission_in(
        &manager.active_sessions,
        Some(manager.event_dispatcher()),
        session_id,
        request_id,
        approved,
    )
    .await
}

pub async fn approve_all_pending_tool_approvals_in(
    active_sessions: &RwLock<HashMap<String, AgentSession>>,
    dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
    session_id: &str,
    include_hard_approvals: bool,
) -> Result<Vec<String>, String> {
    let drained = {
        let active = active_sessions.read().await;
        let Some(session) = active.get(session_id) else {
            return Err(format!("Session not found: {}", session_id));
        };

        let mut approvals = session.pending_approvals.write().await;
        drain_matching_approvals(&mut approvals, include_hard_approvals)
    };

    let resolved_ids: Vec<String> = drained.iter().map(|(id, _)| id.clone()).collect();
    for (tool_call_id, data) in drained {
        complete_resolved_approval(dispatcher.as_deref(), session_id, tool_call_id, true, data);
    }

    Ok(resolved_ids)
}

pub async fn approve_all_pending_tool_approvals(
    manager: &AgentSessionManager,
    session_id: &str,
    include_hard_approvals: bool,
) -> Result<Vec<String>, String> {
    approve_all_pending_tool_approvals_in(
        &manager.active_sessions,
        Some(manager.event_dispatcher()),
        session_id,
        include_hard_approvals,
    )
    .await
}

fn pending_approval_ids(
    approvals: &HashMap<String, PendingApprovalData>,
    include_hard_approvals: bool,
) -> Vec<String> {
    approvals
        .iter()
        .filter(|(_, approval)| {
            // A code-enforced approval is never auto-approved, not even by Full
            // Auto: only the user may answer it (#3523).
            !crate::agent::tool_approvals::requires_unconditional_approval(&approval.tool_name)
                && (include_hard_approvals
                    || crate::agent::tool_approvals::pending_approval_is_auto_approvable_in_yolo(
                        approval.approval_kind,
                    ))
        })
        .map(|(tool_call_id, _)| tool_call_id.clone())
        .collect()
}

fn drain_matching_approvals(
    approvals: &mut HashMap<String, PendingApprovalData>,
    include_hard_approvals: bool,
) -> Vec<(String, PendingApprovalData)> {
    pending_approval_ids(approvals, include_hard_approvals)
        .into_iter()
        .filter_map(|tool_call_id| {
            approvals
                .remove(&tool_call_id)
                .map(|data| (tool_call_id, data))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{drain_matching_approvals, pending_approval_counts_in, pending_approval_ids};
    use crate::agent::state::{build_test_session, PendingApprovalData, PendingApprovalKind};
    use std::collections::HashMap;
    use tokio::sync::{oneshot, RwLock};

    #[test]
    fn filters_out_hard_approvals_from_yolo_auto_approval() {
        let (standard_tx, _standard_rx) = oneshot::channel();
        let (hard_tx, _hard_rx) = oneshot::channel();

        let mut approvals = HashMap::new();
        approvals.insert(
            "soft-tool".to_string(),
            PendingApprovalData {
                sender: standard_tx,
                tool_name: "runShell".to_string(),
                arguments: "{}".to_string(),
                approval_kind: PendingApprovalKind::Standard,
                request_id: None,
                description: None,
                input_preview: None,
            },
        );
        approvals.insert(
            "hard-tool".to_string(),
            PendingApprovalData {
                sender: hard_tx,
                tool_name: "runShell".to_string(),
                arguments: "{}".to_string(),
                approval_kind: PendingApprovalKind::Hard,
                request_id: None,
                description: None,
                input_preview: None,
            },
        );

        let approved_ids = pending_approval_ids(&approvals, false);
        assert_eq!(approved_ids, vec!["soft-tool".to_string()]);
    }

    #[test]
    fn unsafe_mode_auto_approves_hard_approvals_too() {
        let (standard_tx, _standard_rx) = oneshot::channel();
        let (hard_tx, _hard_rx) = oneshot::channel();

        let mut approvals = HashMap::new();
        approvals.insert(
            "soft-tool".to_string(),
            PendingApprovalData {
                sender: standard_tx,
                tool_name: "runShell".to_string(),
                arguments: "{}".to_string(),
                approval_kind: PendingApprovalKind::Standard,
                request_id: None,
                description: None,
                input_preview: None,
            },
        );
        approvals.insert(
            "hard-tool".to_string(),
            PendingApprovalData {
                sender: hard_tx,
                tool_name: "runShell".to_string(),
                arguments: "{}".to_string(),
                approval_kind: PendingApprovalKind::Hard,
                request_id: None,
                description: None,
                input_preview: None,
            },
        );

        let approved_ids = pending_approval_ids(&approvals, true);
        assert_eq!(approved_ids.len(), 2);
    }

    #[test]
    fn code_enforced_approvals_stay_pending_under_non_canonical_spellings() {
        let mut approvals = HashMap::new();
        approvals.insert(
            "upper".to_string(),
            approval_for_tool("TOOL__selectTools", PendingApprovalKind::Hard),
        );
        approvals.insert(
            "spaced".to_string(),
            approval_for_tool(" tool__selectTools", PendingApprovalKind::Hard),
        );
        approvals.insert(
            "soft".to_string(),
            approval_for_tool("runShell", PendingApprovalKind::Standard),
        );
        assert_eq!(
            pending_approval_ids(&approvals, true),
            vec!["soft".to_string()]
        );
    }

    fn approval_for_tool(tool_name: &str, kind: PendingApprovalKind) -> PendingApprovalData {
        let (sender, _rx) = oneshot::channel();
        PendingApprovalData {
            sender,
            tool_name: tool_name.to_string(),
            arguments: "{}".to_string(),
            approval_kind: kind,
            request_id: None,
            description: None,
            input_preview: None,
        }
    }

    fn sample_approval(kind: PendingApprovalKind) -> PendingApprovalData {
        approval_for_tool("runShell", kind)
    }

    #[test]
    fn drain_yolo_removes_standard_and_leaves_hard() {
        let mut approvals = HashMap::new();
        approvals.insert(
            "soft-tool".to_string(),
            sample_approval(PendingApprovalKind::Standard),
        );
        approvals.insert(
            "hard-tool".to_string(),
            sample_approval(PendingApprovalKind::Hard),
        );

        let drained = drain_matching_approvals(&mut approvals, false);
        let drained_ids: Vec<_> = drained.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(drained_ids, vec!["soft-tool"]);
        assert!(approvals.contains_key("hard-tool"));
        assert!(!approvals.contains_key("soft-tool"));
    }

    #[test]
    fn drain_unsafe_removes_all_pending_approvals() {
        let mut approvals = HashMap::new();
        approvals.insert(
            "soft-tool".to_string(),
            sample_approval(PendingApprovalKind::Standard),
        );
        approvals.insert(
            "hard-tool".to_string(),
            sample_approval(PendingApprovalKind::Hard),
        );

        let drained = drain_matching_approvals(&mut approvals, true);
        assert_eq!(drained.len(), 2);
        assert!(approvals.is_empty());
    }

    /// #3523: even Full Auto may not answer a code-enforced card for the user.
    #[test]
    fn drain_unsafe_leaves_a_code_enforced_tool_waiting() {
        let mut approvals = HashMap::new();
        approvals.insert(
            "policy-tool".to_string(),
            approval_for_tool("workspace__runShell", PendingApprovalKind::Hard),
        );
        approvals.insert(
            "enforced-tool".to_string(),
            approval_for_tool("tool__selectTools", PendingApprovalKind::Hard),
        );

        let drained = drain_matching_approvals(&mut approvals, true);
        let drained_ids: Vec<_> = drained.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(drained_ids, vec!["policy-tool"]);
        assert!(approvals.contains_key("enforced-tool"));
    }

    #[tokio::test]
    async fn counts_pending_approvals_per_active_session() {
        let mut active_sessions: HashMap<String, _> = HashMap::new();

        let session_with_approvals = build_test_session("session-with-approvals");
        {
            let mut approvals = session_with_approvals.pending_approvals.write().await;
            approvals.insert(
                "call-1".to_string(),
                sample_approval(PendingApprovalKind::Standard),
            );
            approvals.insert(
                "call-2".to_string(),
                sample_approval(PendingApprovalKind::Hard),
            );
        }
        active_sessions.insert("session-with-approvals".to_string(), session_with_approvals);
        active_sessions.insert(
            "idle-session".to_string(),
            build_test_session("idle-session"),
        );

        let active_sessions = RwLock::new(active_sessions);
        let counts = pending_approval_counts_in(&active_sessions).await;

        assert_eq!(counts.get("session-with-approvals").copied(), Some(2));
        // A session with no pending approvals must not claim a bell badge (#2971).
        assert_eq!(counts.get("idle-session"), None);
    }
}

impl AgentSessionManager {
    /// Respond to a pending tool execution approval
    pub async fn respond_tool_approval(
        &self,
        session_id: &str,
        tool_call_id: &str,
        approved: bool,
    ) -> Result<(), String> {
        respond_tool_approval(self, session_id, tool_call_id, approved).await
    }

    pub async fn respond_channel_permission(
        &self,
        session_id: &str,
        request_id: &str,
        approved: bool,
    ) -> Result<String, String> {
        respond_channel_permission(self, session_id, request_id, approved).await
    }

    pub async fn list_pending_approvals(&self, session_id: &str) -> Vec<PendingApprovalSummary> {
        list_pending_approvals_in(&self.active_sessions, session_id).await
    }

    pub async fn pending_approval_counts(&self) -> HashMap<String, usize> {
        pending_approval_counts_in(&self.active_sessions).await
    }
}
