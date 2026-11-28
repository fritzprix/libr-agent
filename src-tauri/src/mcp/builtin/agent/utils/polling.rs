use super::extraction::format_message_summary;
use super::payload::{build_agent_session_tool_data, check_session_next_actions};
use super::query::{count_session_turns, fetch_session_value};
use crate::agent::concurrency::{
    acquire_queued_permit, session_cancel_token, ConcurrencyGate, QueuedPermitError,
};
use crate::agent::state::AgentSession;
use crate::mcp::types::{MCPContent, MCPResult};
use crate::repositories::{MessageRepository, SessionRepository};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;
use tokio::time::sleep;

pub fn extract_session_status(session: &Value) -> String {
    session
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string()
}

pub fn is_terminal_status(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "idle" | "terminated" | "failed" | "error"
    )
}

pub fn is_wait_complete_status(status: &str) -> bool {
    is_terminal_status(status) || status.eq_ignore_ascii_case("paused")
}

/// When a blocking wait times out, promote to success if the child already
/// settled. Avoids false timeouts when Idle races the deadline or a
/// `Notify::notify_waiters` wake is lost between status read and `select!`.
pub fn should_promote_wait_timeout_to_terminal(status: &str) -> bool {
    is_wait_complete_status(status)
}

/// Map a freshly fetched session JSON into a wait-success tuple when the child
/// already settled. Used by [`handle_wait_timeout_result`] after a timeout error
/// (and covered by unit tests without a live [`AgentSessionManager`]).
///
/// The `u64` is a loop-wake placeholder (`1`); callers currently discard it.
pub fn promote_settled_session_after_wait_timeout(session: Option<Value>) -> Option<(Value, u64)> {
    let session = session?;
    let status = extract_session_status(&session);
    if should_promote_wait_timeout_to_terminal(&status) {
        Some((session, 1))
    } else {
        None
    }
}

/// The runtime primitives a delegated wait (`checkSession(wait=true)` /
/// `messageToSession(waitForResponse=true)`) needs, as plain references.
///
/// Deliberately free of `AgentSessionManager` and `AppHandle`: the full wait
/// orchestration ([`run_delegated_wait`]) can be exercised end-to-end in
/// integration tests against these primitives alone. A `Wry` `AppHandle`
/// cannot be fabricated in a test process — the previous zero-filled mock
/// was an invalid value (UB) and is banned (#3086 G2.2).
pub struct DelegatedWaitDeps<'a> {
    /// Shared agent concurrency gate (parent + child slots).
    pub gate: &'a ConcurrencyGate,
    /// In-memory active-session map (the same instance the manager runs on).
    pub active_sessions: &'a Arc<RwLock<HashMap<String, AgentSession>>>,
    /// Session repository used to poll the target session's status.
    pub session_repo: &'a Arc<dyn SessionRepository>,
}

pub async fn wait_until_session_terminal(
    session_repo: &Arc<dyn SessionRepository>,
    session_id: &str,
    timeout_seconds: u64,
    caller_session_id: Option<&str>,
) -> Result<(Value, u64), String> {
    const HEARTBEAT: Duration = Duration::from_secs(30);

    let bus = crate::state::get_session_bus();
    let child_notifier = bus.get_or_create(session_id);
    let caller_notifier = caller_session_id.map(|id| bus.get_or_create(id));
    let caller_cancel_pending: Option<Arc<std::sync::atomic::AtomicBool>> = match caller_session_id
    {
        Some(id) => crate::state::get_session_cancel_pending(id).await,
        None => None,
    };

    let started_at = Instant::now();
    let mut wake_count: u64 = 0;

    loop {
        if let Some(ref flag) = caller_cancel_pending {
            if flag.load(Ordering::Relaxed) {
                return Err(format!(
                    "agent__checkSession interrupted: calling session was cancelled while waiting for '{}'",
                    session_id
                ));
            }
        }

        // Subscribe before the status read so a notify_one permit issued while
        // we fetch is not lost. notify_waiters alone still requires an active
        // waiter; session_bus also calls notify_one for late registrants.
        let child_notified = child_notifier.notified();
        let caller_wait = async {
            if let Some(ref notifier) = caller_notifier {
                notifier.notified().await;
            } else {
                futures::future::pending::<()>().await;
            }
        };
        tokio::pin!(caller_wait);

        let session = fetch_session_value(session_repo, session_id)
            .await?
            .ok_or_else(|| format!("Agent session '{}' not found", session_id))?;

        wake_count = wake_count.saturating_add(1);
        if is_wait_complete_status(&extract_session_status(&session)) {
            return Ok((session, wake_count));
        }

        let remaining = if timeout_seconds == 0 {
            None
        } else {
            let limit = Duration::from_secs(timeout_seconds.clamp(5, 86_400));
            let elapsed = started_at.elapsed();
            if elapsed >= limit {
                // Deadline hit: re-read once so Idle-during-wait is not a false timeout.
                if let Some(session) = fetch_session_value(session_repo, session_id).await? {
                    wake_count = wake_count.saturating_add(1);
                    let status = extract_session_status(&session);
                    if is_wait_complete_status(&status) {
                        log::info!(
                            "checkSession wait deadline recovered settled session {}: status={}, wake_count={}",
                            session_id,
                            status,
                            wake_count
                        );
                        return Ok((session, wake_count));
                    }
                }
                return Err(format!(
                    "agent__checkSession timed out after {}s for session {}",
                    timeout_seconds, session_id
                ));
            }
            Some(limit - elapsed)
        };

        let sleep_cap = remaining.map(|r| r.min(HEARTBEAT)).unwrap_or(HEARTBEAT);

        tokio::select! {
            _ = sleep(sleep_cap) => {}
            _ = child_notified => {}
            _ = &mut caller_wait => {}
        }
    }
}

/// Ensure the parent holds an active concurrency permit for a delegated wait.
///
/// The permit is normally held already (the Busy parent's tool is executing).
/// It can be legitimately missing when a **previous wait in the same tool
/// batch** ended abnormally with the gate full and left the permit unheld —
/// tool calls run sequentially, so a second `checkSession(wait=true)` /
/// `messageToSession(waitForResponse=true)` would otherwise fail with
/// "not holding an active concurrency permit" (#3086 G2.1). In that case the
/// caller re-enters the gate's queue (`acquire_queued_permit`, the same
/// cancellable queue the LLM-turn guard uses) instead of erroring.
async fn take_or_reacquire_caller_permit(
    deps: &DelegatedWaitDeps<'_>,
    caller_session_id: &str,
    timeout_seconds: u64,
) -> Result<crate::agent::concurrency::ActiveAgentPermit, String> {
    {
        let mut active = deps.active_sessions.write().await;
        if let Some(session) = active.get_mut(caller_session_id) {
            if let Some(permit) = session.active_permit.take() {
                return Ok(permit);
            }
        }
    }

    // #3086 S3.1: bound the queue by the wait's own timeout — a caller that
    // cannot re-enter the gate within the tool's wait budget returns a
    // timeout result (categorized as `timeout` by the caller) instead of
    // waiting indefinitely before the wait even starts.
    let queued = tokio::time::timeout(
        std::time::Duration::from_secs(timeout_seconds.max(1)),
        acquire_queued_permit(deps.gate, deps.active_sessions, caller_session_id),
    )
    .await;
    match queued {
        Ok(Ok(permit)) => {
            log::info!(
                "Caller session {} had no active permit at wait start; re-acquired one through the concurrency queue (#3086 G2.1).",
                caller_session_id
            );
            Ok(permit)
        }
        Ok(Err(QueuedPermitError::Cancelled)) => Err(format!(
            "agent__checkSession interrupted: calling session {} was cancelled while waiting for a concurrency slot",
            caller_session_id
        )),
        // No active session to attach a queued wait to: preserve the
        // pre-existing wording so callers/tests keep matching on it.
        Ok(Err(QueuedPermitError::MissingSession)) => Err(format!(
            "Caller session {} is not holding an active concurrency permit",
            caller_session_id
        )),
        Ok(Err(QueuedPermitError::Gate(error))) => Err(error),
        Err(_) => Err(format!(
            "agent__checkSession timed out after {}s waiting for a concurrency slot for caller session {}",
            timeout_seconds, caller_session_id
        )),
    }
}

/// Put a resumed permit back on the caller's entry in the active-session
/// map (#3086 G3.3: one helper for all restore paths; the permit drops and
/// returns to the gate when the caller has vanished).
async fn return_permit_to_caller(
    deps: &DelegatedWaitDeps<'_>,
    caller_session_id: &str,
    permit: crate::agent::concurrency::ActiveAgentPermit,
) {
    let mut active = deps.active_sessions.write().await;
    match active.get_mut(caller_session_id) {
        Some(session) => session.active_permit = Some(permit),
        None => {
            log::warn!(
                "Caller session {} vanished during its wait; returned its active permit to the gate.",
                caller_session_id
            );
        }
    }
}

/// The full delegated-wait orchestration used by `checkSession(wait=true)`
/// and `messageToSession(waitForResponse=true)`:
///
/// 1. Secure the caller's active permit ([`take_or_reacquire_caller_permit`])
///    **before** suspending, so a parent without a slot queues instead of
///    failing mid-wait.
/// 2. Suspend the parent (Busy → Suspended): the suspended guard keeps the
///    suspended slot while returning the active slot to the gate, so the
///    child can run.
/// 3. Wait for the child's terminal status with the caller's cancellation
///    token observed via `wait_until_session_terminal` (explicit token
///    lookup — a vanished caller is reported, never waited on silently).
/// 4. Restore the caller's active permit: on a normal end keep waiting
///    (cancellably) until a slot frees; on an abnormal end (timeout,
///    caller-cancelled, paused child) deliver the tool result now — take the
///    slot if one is free, otherwise leave the permit missing and let the LLM
///    loop re-acquire it via `ensure_active_permit_for_llm` (#3086 G1.1).
///
/// Returns the child session JSON on success, or a `String` error to surface
/// to the caller (`interrupted` / `timed out` / permit failures).
pub async fn run_delegated_wait(
    deps: &DelegatedWaitDeps<'_>,
    caller_session_id: &str,
    session_id: &str,
    timeout_seconds: u64,
) -> Result<(Value, u64), String> {
    let mut active_permit =
        Some(take_or_reacquire_caller_permit(deps, caller_session_id, timeout_seconds).await?);
    let suspended = match deps.gate.suspend_agent(&mut active_permit).await {
        Ok(suspended) => suspended,
        Err(error) => {
            if let Some(permit) = active_permit.take() {
                return_permit_to_caller(deps, caller_session_id, permit).await;
            }
            return Err(error);
        }
    };
    // #3086 G1.4: explicit token lookup. The caller's permit was just taken
    // from this same map, so a vanished caller session means the wait cannot
    // be attributed to anyone — report it instead of waiting on a fresh token
    // that can never fire. Dropping `suspended` releases the suspended slot;
    // `suspend_agent` already returned the active slot to the gate.
    let caller_cancel_token =
        match session_cancel_token(deps.active_sessions, caller_session_id).await {
            Some(token) => token,
            None => {
                return Err(format!(
                    "Caller session {} disappeared after suspending its concurrency permit",
                    caller_session_id
                ));
            }
        };
    let res = wait_until_session_terminal(
        deps.session_repo,
        session_id,
        timeout_seconds,
        Some(caller_session_id),
    )
    .await;
    // #3086 G1.1: restore the caller's active permit. On a normal completion
    // keep waiting (cancellably) until a slot frees, so a Busy caller never
    // runs LLM turns without a permit. When the wait ended abnormally (child
    // cancelled/paused, timeout) or the caller itself was cancelled, deliver
    // the tool result now: try the slot without blocking, and let the loop
    // re-acquire (cancellable) before its next LLM request via
    // `ensure_active_permit_for_llm`.
    let wait_ended_abnormally = res.is_err()
        || caller_cancel_token.is_cancelled()
        || matches!(
            &res,
            Ok((session_data, _))
                if extract_session_status(session_data).eq_ignore_ascii_case("paused")
        );
    if wait_ended_abnormally {
        if let Some(resumed) = suspended.try_resume() {
            return_permit_to_caller(deps, caller_session_id, resumed).await;
        } else {
            log::info!(
                "Gate full when caller session {} finished its wait; it re-acquires its active permit before the next LLM turn (#3086).",
                caller_session_id
            );
        }
    } else {
        match suspended.resume_cancellable(&caller_cancel_token).await {
            Ok(resumed) => return_permit_to_caller(deps, caller_session_id, resumed).await,
            // The caller was cancelled while waiting for a slot to resume
            // into: surface the error like the pre-extraction path did —
            // the session loop's cancel checks take over from here.
            Err(error) => return Err(error),
        }
    }
    res
}

pub async fn handle_wait_timeout_result(
    wait_result: Result<(Value, u64), String>,
    session_repo: Option<&Arc<dyn SessionRepository>>,
    session_id: &str,
    timeout_seconds: u64,
    tool_name: &str,
    is_spawn: bool,
) -> Result<(Value, u64), Result<MCPResult, String>> {
    match wait_result {
        Ok(res) => Ok(res),
        Err(e) => {
            let (category, _) = crate::mcp::error_normalization::categorize_session_api_error(&e);
            if matches!(
                category,
                crate::mcp::error_normalization::ExternalMcpErrorCategory::Timeout
            ) {
                // Single fetch: promote if settled, else reuse status for timeout text.
                let fetched_session = match session_repo {
                    Some(session_repo) => fetch_session_value(session_repo, session_id)
                        .await
                        .ok()
                        .flatten(),
                    None => None,
                };

                if let Some((session, wake_count)) =
                    promote_settled_session_after_wait_timeout(fetched_session.clone())
                {
                    log::info!(
                        "Promoting checkSession wait timeout to terminal for session {}: status={}",
                        session_id,
                        extract_session_status(&session)
                    );
                    return Ok((session, wake_count));
                }

                let (session_status, turn_count, latest_msgs_str, latest_msgs_json) =
                    match session_repo {
                        Some(_) => {
                            let session_status = fetched_session
                                .as_ref()
                                .map(extract_session_status)
                                .unwrap_or_else(|| "unknown".to_string());
                            let turn_count = count_session_turns(session_id).await;

                            let repo = crate::state::get_message_repository();
                            let mut messages = repo
                                .get_messages_by_session(session_id, 5)
                                .await
                                .unwrap_or_default();
                            messages.reverse();

                            let mut msgs_str = String::new();
                            let mut msgs_json = Vec::new();

                            if !messages.is_empty() {
                                msgs_str.push_str("\n\nLatest workflow messages:\n");
                                for msg in &messages {
                                    let summary = format_message_summary(msg);
                                    msgs_str
                                        .push_str(&format!("  - [{}]: {}\n", msg.role, summary));
                                    msgs_json.push(json!({
                                        "role": msg.role,
                                        "summary": summary,
                                        "createdAt": msg.created_at,
                                    }));
                                }
                            }

                            (session_status, turn_count, msgs_str, msgs_json)
                        }
                        None => ("unknown".to_string(), 0, String::new(), Vec::new()),
                    };

                let display_id = crate::utils::session_id::display_session_id(session_id);
                let text = if is_spawn {
                    format!(
                        "Child session created (ID: {}) but waiting for completion timed out after {}s.\n\nThe agent is likely still working. Use agent__checkSession(sessionId=\"{}\", wait=true) later to fetch the final result.{}\n\nCurrent status: {}",
                        display_id, timeout_seconds, display_id, latest_msgs_str, session_status
                    )
                } else {
                    format!(
                        "Waiting for session {} timed out after {}s. The agent is likely still working.\n\nYou can call agent__checkSession(sessionId=\"{}\", wait=true) again to continue waiting, or use agent__listAgents(type=\"sessions\") to confirm it is still active.{}\n\nCurrent status: {}",
                        display_id, timeout_seconds, display_id, latest_msgs_str, session_status
                    )
                };

                let mut data = build_agent_session_tool_data(
                    tool_name,
                    session_id,
                    &text,
                    &session_status,
                    "timeout",
                    turn_count,
                    check_session_next_actions(session_id),
                );
                data.insert("timeout".to_string(), json!(true));
                data.insert("timeoutSeconds".to_string(), json!(timeout_seconds));
                data.insert(
                    "errorCategory".to_string(),
                    Value::String("timeout".to_string()),
                );
                data.insert("error".to_string(), Value::String(e));
                data.insert("latestMessages".to_string(), json!(latest_msgs_json));

                if is_spawn {
                    data.insert("id".to_string(), Value::String(display_id));
                }

                Err(Ok(MCPResult {
                    content: Some(vec![MCPContent::Text { text }]),
                    structured_content: Some(Value::Object(data)),
                    is_error: Some(false),
                }))
            } else {
                Err(Err(e))
            }
        }
    }
}
