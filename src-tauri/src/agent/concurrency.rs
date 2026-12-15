/// Per-provider LLM request concurrency and process execution limits.
///
/// One provider slot belongs to a **slot-holding session**, not to a single
/// HTTP request (#3538): a `Busy` workflow keeps its slot across the tool ↔ LLM
/// turns so concurrent sessions cannot interleave and thrash the provider's
/// prompt cache. The slot is released when the session stops being `Busy`
/// (`Idle` / `Error` / `Paused`, delete, [`AgentSession::clear`]) and right
/// before a blocking wait that does not need provider capacity (child wait,
/// blocking process wait, tool approval, user prompt); the next LLM call
/// re-acquires it lazily through [`ensure_session_provider_permit`].
///
/// Each provider has its own semaphore so unrelated providers never block each
/// other, and `maxConcurrentRequests` caps concurrent slot-holding sessions per
/// provider (unset = unlimited, #3496).
///
/// Process concurrency (shell / code tool execution) is global and unchanged:
///   - `active_process`: processes actively running.
///   - `suspended_process`: processes blocked on `pollProcess`.
use crate::agent::events::{AgentEvent, AgentEventDispatcher};
use crate::agent::state::AgentSession;
use crate::repositories::settings_repository::SettingsRepository;
use crate::repositories::SessionStatus;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_MAX_ACTIVE_PROCESSES: u32 = 10;
pub const DEFAULT_MAX_SUSPENDED_PROCESSES: u32 = 20;

/// Error code of an acquire that was cancelled while queued or before it
/// started. Callers end the turn quietly instead of reporting a failure
/// (the session was paused / stopped / terminated, #3538).
pub const SLOT_CANCELLED_CODE: &str = "CONCURRENCY_GATE_CANCELLED";
/// Error code of an acquire the gate could not serve (semaphore closed).
pub const SLOT_CLOSED_CODE: &str = "CONCURRENCY_GATE_CLOSED";

/// A held LLM request permit for a specific provider.
/// Dropping it returns the slot to that provider's semaphore.
#[derive(Debug)]
pub struct LlmRequestPermit {
    /// The provider this slot belongs to. Checked before a request runs on a
    /// different provider (fallback, `update_session_config`): the old permit
    /// is dropped before the new one is acquired, so a session never holds two.
    provider_id: String,
    _permit: OwnedSemaphorePermit,
}

impl LlmRequestPermit {
    fn new(provider_id: &str, permit: OwnedSemaphorePermit) -> Self {
        Self {
            provider_id: provider_id.to_string(),
            _permit: permit,
        }
    }

    /// Provider whose slot this permit holds.
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }
}

/// Why a session could not get its provider slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderSlotError {
    /// The acquire was cancelled: the session was paused, stopped, or
    /// terminated, or it stopped being `Busy` while the acquire queued.
    Cancelled(String),
    /// The gate could not hand out a permit (semaphore closed).
    Closed(String),
}

impl ProviderSlotError {
    pub fn message(&self) -> &str {
        match self {
            Self::Cancelled(message) | Self::Closed(message) => message,
        }
    }

    /// Error code for [`crate::agent::llm::types::AgentRuntimeError`].
    pub fn code(&self) -> &'static str {
        match self {
            Self::Cancelled(_) => SLOT_CANCELLED_CODE,
            Self::Closed(_) => SLOT_CLOSED_CODE,
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled(_))
    }
}

/// Where the permit of a request lives for the length of that request.
#[derive(Debug)]
pub enum SessionProviderPermit {
    /// Stored on the session (`AgentSession::provider_llm_permit`): held across
    /// the following tool ↔ LLM turns and released on a non-`Busy` status.
    Session,
    /// The session is not `Busy` (manual compaction, unloaded session, tests):
    /// keep this RAII permit for the length of the call.
    Local(LlmRequestPermit),
}

/// Per-provider semaphore entry. Tracks the current limit and owns the
/// semaphore. Limit changes recreate the semaphore on the next request.
#[derive(Debug)]
struct ProviderSlot {
    semaphore: Arc<Semaphore>,
    /// `None` = unlimited; `Some(n)` = at most n concurrent requests.
    limit: Option<u32>,
}

impl ProviderSlot {
    fn new(limit: Option<u32>) -> Self {
        let semaphore = match limit {
            Some(n) => Arc::new(Semaphore::new(n as usize)),
            None => Arc::new(Semaphore::new(Semaphore::MAX_PERMITS)),
        };
        Self { semaphore, limit }
    }
}

#[derive(Debug)]
pub struct ActiveProcessPermit {
    _permit: OwnedSemaphorePermit,
}

impl ActiveProcessPermit {
    fn new(permit: OwnedSemaphorePermit) -> Self {
        Self { _permit: permit }
    }
}

#[derive(Debug)]
pub struct ConcurrencyGate {
    /// Per-provider LLM request semaphores.
    providers: RwLock<HashMap<String, ProviderSlot>>,
    /// Shell / code processes actively running.
    active_process: Arc<Semaphore>,
    /// Processes blocked on `pollProcess`.
    suspended_process: Arc<Semaphore>,
}

impl ConcurrencyGate {
    pub fn new(max_active_processes: u32, max_suspended_processes: u32) -> Self {
        Self {
            providers: RwLock::new(HashMap::new()),
            active_process: Arc::new(Semaphore::new(max_active_processes as usize)),
            suspended_process: Arc::new(Semaphore::new(max_suspended_processes as usize)),
        }
    }

    // ── Per-provider LLM request slots ──────────────────────────────────────

    /// Resolve the effective limit for a provider by reading `serviceConfigs`
    /// and `customProviders` from the settings store at call time (dynamic,
    /// no restart required).
    async fn effective_limit(provider_id: &str) -> Option<u32> {
        read_provider_max_concurrent_requests(provider_id).await
    }

    /// Ensure the provider's semaphore matches the current limit. Returns the
    /// semaphore to acquire. If the limit changed, the old semaphore is replaced
    /// and in-flight permits on the old one finish naturally.
    async fn provider_semaphore(&self, provider_id: &str) -> Arc<Semaphore> {
        let desired_limit = Self::effective_limit(provider_id).await;

        // Fast path: read lock only.
        {
            let providers = self.providers.read().await;
            if let Some(slot) = providers.get(provider_id) {
                if slot.limit == desired_limit {
                    return Arc::clone(&slot.semaphore);
                }
            }
        }

        // Slow path: write lock to insert or update.
        let mut providers = self.providers.write().await;
        let slot = providers
            .entry(provider_id.to_string())
            .or_insert_with(|| ProviderSlot::new(desired_limit));

        if slot.limit != desired_limit {
            // Limit changed: replace the semaphore. In-flight permits on the
            // old Arc keep it alive until they drop.
            *slot = ProviderSlot::new(desired_limit);
        }

        Arc::clone(&slot.semaphore)
    }

    /// Acquire a per-provider LLM request permit. Blocks until one is free.
    pub async fn acquire_llm_request(&self, provider_id: &str) -> Result<LlmRequestPermit, String> {
        let semaphore = self.provider_semaphore(provider_id).await;
        let permit = semaphore.acquire_owned().await.map_err(|_| {
            format!(
                "ConcurrencyGate: provider '{}' semaphore closed",
                provider_id
            )
        })?;
        Ok(LlmRequestPermit::new(provider_id, permit))
    }

    /// Try to acquire a per-provider LLM request permit without blocking.
    pub async fn try_acquire_llm_request(&self, provider_id: &str) -> Option<LlmRequestPermit> {
        let semaphore = self.provider_semaphore(provider_id).await;
        semaphore
            .try_acquire_owned()
            .ok()
            .map(|permit| LlmRequestPermit::new(provider_id, permit))
    }

    /// Acquire a per-provider LLM request permit, aborting if `cancel` fires.
    pub async fn acquire_llm_request_cancellable(
        &self,
        provider_id: &str,
        cancel: &CancellationToken,
    ) -> Result<LlmRequestPermit, String> {
        if cancel.is_cancelled() {
            return Err(format!(
                "Cancelled before acquiring LLM request permit for provider '{}'",
                provider_id
            ));
        }
        let semaphore = self.provider_semaphore(provider_id).await;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                Err(format!(
                    "Cancelled while waiting for LLM request permit for provider '{}'",
                    provider_id
                ))
            }
            permit = semaphore.acquire_owned() => {
                permit
                    .map(|permit| LlmRequestPermit::new(provider_id, permit))
                    .map_err(|_| format!("ConcurrencyGate: provider '{}' semaphore closed", provider_id))
            }
        }
    }

    // ── Process slots (unchanged) ───────────────────────────────────────────

    /// Acquire an active process slot. Blocks until one is available.
    pub async fn acquire_active_process(&self) -> Result<ActiveProcessPermit, String> {
        let permit = Arc::clone(&self.active_process)
            .acquire_owned()
            .await
            .map_err(|_| "ConcurrencyGate: active process semaphore closed".to_string())?;
        Ok(ActiveProcessPermit::new(permit))
    }

    /// Active → Suspended transition for a process (entry to `pollProcess` wait).
    pub async fn suspend_process(&self) -> Result<(), String> {
        self.suspended_process
            .acquire()
            .await
            .map_err(|_| "ConcurrencyGate: suspended process semaphore closed".to_string())?
            .forget();
        self.active_process.add_permits(1);
        Ok(())
    }

    /// Suspended → Active transition for a process (exit from `pollProcess` wait).
    pub async fn resume_process(&self) -> Result<(), String> {
        self.active_process
            .acquire()
            .await
            .map_err(|_| "ConcurrencyGate: active process semaphore closed on resume".to_string())?
            .forget();
        self.suspended_process.add_permits(1);
        Ok(())
    }
}

// ── Session-scoped provider slots (#3538) ────────────────────────────────────

/// What the session-scoped acquire decided under the session lock.
enum PermitDecision {
    /// The session already holds a slot for this provider: reuse it.
    Held,
    /// Acquire and store the slot on the `Busy` session.
    Attach(CancellationToken),
    /// Acquire a slot for this call only (session not `Busy`, or not loaded).
    LocalOnly(Option<CancellationToken>),
}

/// RAII guard that clears the `waitingForSlot` flag — the field snapshot
/// endpoints read (#3435) and the emitted event — on every exit path, including
/// `JoinHandle::abort()`, which drops the waiting future at its `.await` point.
struct WaitingForSlotGuard {
    active_sessions: Option<Arc<RwLock<HashMap<String, AgentSession>>>>,
    session_id: String,
    dispatcher: Option<Arc<dyn AgentEventDispatcher>>,
}

impl Drop for WaitingForSlotGuard {
    fn drop(&mut self) {
        if let Some(active_sessions) = self.active_sessions.take() {
            clear_waiting_for_slot_flag(&active_sessions, &self.session_id);
        }
        if let Some(dispatcher) = &self.dispatcher {
            let _ = dispatcher.emit_agent_event(AgentEvent::WaitingForSlot {
                session_id: self.session_id.clone(),
                waiting_for_slot: false,
            });
        }
    }
}

/// Clear `waiting_for_slot` in memory, from a short-lived task when the map lock
/// is busy so no snapshot can report a stale `queued` state.
fn clear_waiting_for_slot_flag(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) {
    if let Ok(mut active) = active_sessions.try_write() {
        if let Some(session) = active.get_mut(session_id) {
            session.waiting_for_slot = false;
        }
        return;
    }
    let sessions = Arc::clone(active_sessions);
    let target = session_id.to_string();
    let clear_target = target.clone();
    let clear = async move {
        if let Some(session) = sessions.write().await.get_mut(&clear_target) {
            session.waiting_for_slot = false;
        }
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(clear);
        }
        Err(_) => log::debug!(
            "No runtime to clear waitingForSlot of session {} (shutting down)",
            target
        ),
    }
}

/// Acquire one provider slot, announcing `waitingForSlot` only when the acquire
/// actually queues (#3435). A cancelled acquire is reported as
/// [`ProviderSlotError::Cancelled`] so the caller can end the turn quietly.
async fn acquire_provider_permit(
    gate: &ConcurrencyGate,
    active_sessions: Option<&Arc<RwLock<HashMap<String, AgentSession>>>>,
    provider_id: &str,
    session_id: &str,
    cancel: Option<&CancellationToken>,
    dispatcher: Option<&Arc<dyn AgentEventDispatcher>>,
) -> Result<LlmRequestPermit, ProviderSlotError> {
    // Fast path: a free slot is not a wait, so nothing is announced.
    if let Some(permit) = gate.try_acquire_llm_request(provider_id).await {
        return Ok(permit);
    }
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(ProviderSlotError::Cancelled(format!(
            "Cancelled before acquiring the LLM slot for provider '{}'",
            provider_id
        )));
    }

    // Slow path: this session now waits for a slot.
    let active_sessions = active_sessions.cloned();
    if let Some(sessions) = &active_sessions {
        if let Some(session) = sessions.write().await.get_mut(session_id) {
            session.waiting_for_slot = true;
        }
    }
    if let Some(dispatcher) = dispatcher {
        let _ = dispatcher.emit_agent_event(AgentEvent::WaitingForSlot {
            session_id: session_id.to_string(),
            waiting_for_slot: true,
        });
    }
    let _waiting_guard = WaitingForSlotGuard {
        active_sessions,
        session_id: session_id.to_string(),
        dispatcher: dispatcher.cloned(),
    };

    match cancel {
        Some(token) => gate
            .acquire_llm_request_cancellable(provider_id, token)
            .await
            .map_err(ProviderSlotError::Cancelled),
        None => gate
            .acquire_llm_request(provider_id)
            .await
            .map_err(ProviderSlotError::Closed),
    }
}

/// Give the LLM call that is about to run a provider slot.
///
/// - A `Busy` session keeps one slot per provider in
///   [`AgentSession::provider_llm_permit`], so consecutive turns of the same
///   workflow reuse it and keep the provider's prompt cache warm (#3538).
/// - A different provider (fallback, `update_session_config`) drops the held
///   slot **before** the new acquire: a session never holds two.
/// - A session that is not `Busy` (manual compaction) or not loaded (tests)
///   gets a local RAII permit the caller drops with the request.
///
/// The post-acquire check re-reads the session under the write lock: a pause or
/// terminate that lands while the acquire queued must not leave a permit
/// attached to a session that has no workflow left to release it.
pub async fn ensure_session_provider_permit(
    gate: &ConcurrencyGate,
    active_sessions: Option<&Arc<RwLock<HashMap<String, AgentSession>>>>,
    session_id: &str,
    provider_id: &str,
    dispatcher: Option<&Arc<dyn AgentEventDispatcher>>,
) -> Result<SessionProviderPermit, ProviderSlotError> {
    let decision = match active_sessions {
        None => PermitDecision::LocalOnly(None),
        Some(sessions) => {
            let mut active = sessions.write().await;
            match active.get_mut(session_id) {
                None => PermitDecision::LocalOnly(None),
                Some(session) => {
                    let busy = session.metadata.status == SessionStatus::Busy;
                    let cancel = session.cancellation_token.clone();
                    let holds_matching = session
                        .provider_llm_permit
                        .as_ref()
                        .is_some_and(|permit| permit.provider_id() == provider_id);
                    if holds_matching && busy && !cancel.is_cancelled() {
                        PermitDecision::Held
                    } else {
                        // Not reusable: a stale provider slot, or a slot held by
                        // a session that is no longer `Busy`.
                        session.provider_llm_permit = None;
                        if busy {
                            PermitDecision::Attach(cancel)
                        } else {
                            PermitDecision::LocalOnly(Some(cancel))
                        }
                    }
                }
            }
        }
    };

    match decision {
        PermitDecision::Held => Ok(SessionProviderPermit::Session),
        PermitDecision::LocalOnly(cancel) => {
            let permit = acquire_provider_permit(
                gate,
                active_sessions,
                provider_id,
                session_id,
                cancel.as_ref(),
                dispatcher,
            )
            .await?;
            Ok(SessionProviderPermit::Local(permit))
        }
        PermitDecision::Attach(cancel) => {
            let permit = acquire_provider_permit(
                gate,
                active_sessions,
                provider_id,
                session_id,
                Some(&cancel),
                dispatcher,
            )
            .await?;
            let Some(sessions) = active_sessions else {
                return Ok(SessionProviderPermit::Local(permit));
            };
            let mut active = sessions.write().await;
            match active.get_mut(session_id) {
                Some(session)
                    if session.metadata.status == SessionStatus::Busy
                        && !session.cancellation_token.is_cancelled() =>
                {
                    session.provider_llm_permit = Some(permit);
                    Ok(SessionProviderPermit::Session)
                }
                _ => {
                    // Drops the permit here: the session paused or was
                    // terminated while this acquire queued, and
                    // `apply_session_status` has already released what it held.
                    Err(ProviderSlotError::Cancelled(format!(
                        "Session {} stopped being Busy while waiting for the '{}' LLM slot",
                        session_id, provider_id
                    )))
                }
            }
        }
    }
}

/// Drop the slot a session holds because it is about to block on something that
/// does not need provider capacity: a delegated child, a blocking process wait,
/// a tool approval, or a user prompt.
///
/// Nothing is re-acquired here: the next LLM call takes the slot lazily, so a
/// wait that ends in a rejection or a cancel never takes one.
pub async fn release_session_provider_permit_for_wait(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) {
    let released = {
        let mut active = active_sessions.write().await;
        match active.get_mut(session_id) {
            Some(session) => session.provider_llm_permit.take().is_some(),
            None => false,
        }
    };
    if released {
        log::debug!(
            "Released the provider slot of session {} for a blocking wait",
            session_id
        );
    }
}

/// [`release_session_provider_permit_for_wait`] for call sites that do not
/// carry the active-session map.
pub async fn release_own_provider_slot(session_id: &str) {
    if let Some(active_sessions) = crate::state::try_get_active_sessions() {
        release_session_provider_permit_for_wait(active_sessions, session_id).await;
    }
}

/// Read the `maxConcurrentRequests` for a provider from the settings store.
///
/// Resolution order:
/// 1. `custom:<id>` → look up in `customProviders[]`.
/// 2. Builtin provider → look up in `serviceConfigs[provider]`.
///
/// The limit is opt-in (#3496, backward compatibility with the pre-#3482
/// unlimited behavior): an absent field, an invalid value, or a missing
/// settings row all resolve to unlimited.
///
/// The limit caps **concurrent slot-holding sessions** per provider (#3538),
/// not HTTP requests: a `Busy` session keeps its slot across its tool ↔ LLM
/// turns.
///
/// Returns:
///  - `Some(n)` where n >= 1: enabled with that cap
///  - `None`: unlimited — the field is absent, explicitly `null`, invalid,
///    or the settings row / provider entry is missing.
async fn read_provider_max_concurrent_requests(provider_id: &str) -> Option<u32> {
    // No settings repository (e.g. tests): same as an unset field.
    let repo = crate::state::try_get_settings_repository()?;

    if let Some(custom_id) = provider_id.strip_prefix("custom:") {
        let row = match repo.get("customProviders").await {
            Ok(Some(r)) => r,
            _ => return None,
        };
        let providers: Vec<serde_json::Value> = match serde_json::from_str(&row.value) {
            Ok(v) => v,
            Err(_) => return None,
        };
        for entry in &providers {
            if entry.get("id").and_then(|v| v.as_str()) == Some(custom_id) {
                return parse_max_concurrent_requests(entry.get("maxConcurrentRequests"));
            }
        }
        return None;
    }

    let row = match repo.get("serviceConfigs").await {
        Ok(Some(r)) => r,
        _ => return None,
    };
    let configs: serde_json::Value = match serde_json::from_str(&row.value) {
        Ok(v) => v,
        Err(_) => return None,
    };
    configs.get(provider_id).and_then(|provider_config| {
        parse_max_concurrent_requests(provider_config.get("maxConcurrentRequests"))
    })
}

/// Interpret the `maxConcurrentRequests` JSON value. The limit is opt-in
/// (#3496): only an explicit integer >= 1 caps concurrency.
///  - absent (None)   → `None` (unlimited, the default)
///  - null             → `None` (unlimited)
///  - integer >= 1     → `Some(n)`
///  - anything else     → `None` (invalid input is treated as unset)
fn parse_max_concurrent_requests(value: Option<&serde_json::Value>) -> Option<u32> {
    match value {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => {
            let n = v.as_u64().unwrap_or(0);
            if n >= 1 {
                // Clamp instead of truncate: values above u32::MAX (e.g.
                // 4294967296) would wrap to 0 and create Semaphore::new(0),
                // deadlocking that provider forever (#3484 G1.2).
                Some(u32::try_from(n).unwrap_or(u32::MAX))
            } else {
                None
            }
        }
    }
}

/// Look up a session's cancellation token. `None` when the session is not
/// active — callers must handle that explicitly instead of silently waiting on
/// a fresh token that can never fire (#3086 G1.4).
pub async fn session_cancel_token(
    active_sessions: &Arc<RwLock<HashMap<String, AgentSession>>>,
    session_id: &str,
) -> Option<CancellationToken> {
    active_sessions
        .read()
        .await
        .get(session_id)
        .map(|session| session.cancellation_token.clone())
}

// ─── Tests ───────────────────────────────────────────────────────────────────
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    fn gate() -> ConcurrencyGate {
        ConcurrencyGate::new(10, 20)
    }

    /// Process slot limit is enforced — a (limit+1)-th acquire must block.
    #[tokio::test]
    async fn test_process_slot_limit_enforced() {
        let g = ConcurrencyGate::new(2, 4);
        let _p1 = g.acquire_active_process().await.unwrap();
        let _p2 = g.acquire_active_process().await.unwrap();

        let blocked = timeout(Duration::from_millis(30), g.acquire_active_process()).await;
        assert!(
            blocked.is_err(),
            "Third process acquire should block when all 2 slots are taken"
        );
    }

    /// Process suspend/resume cycle balances slots.
    #[tokio::test]
    async fn test_process_suspend_resume() {
        let g = ConcurrencyGate::new(2, 4);
        let _p1 = g.acquire_active_process().await.unwrap();
        let _p2 = g.acquire_active_process().await.unwrap();

        // Suspend frees an active slot.
        g.suspend_process().await.unwrap();
        let _p3 = timeout(Duration::from_millis(30), g.acquire_active_process())
            .await
            .expect("Should acquire after suspend")
            .unwrap();

        // Resume re-occupies the active slot.
        // Drop p3 first to free one active slot for resume.
        drop(_p3);
        g.resume_process().await.unwrap();
    }

    /// Per-provider isolation: filling provider A does not block provider B.
    #[tokio::test]
    async fn test_per_provider_isolation() {
        let _guard = crate::state::lock_test_global_state().await;
        // Opt-in cap (#3496): provider A is capped at 2 via settings; an
        // unset provider (B) stays unlimited.
        install_settings_service_configs(serde_json::json!({
            "provider_a": { "maxConcurrentRequests": 2 }
        }))
        .await;

        let g = gate();

        // Fill provider A up to its cap.
        let _p1 = g.acquire_llm_request("provider_a").await.unwrap();
        let _p2 = g.acquire_llm_request("provider_a").await.unwrap();

        // Provider A is full: 3rd should block.
        let blocked = timeout(
            Duration::from_millis(30),
            g.acquire_llm_request("provider_a"),
        )
        .await;
        assert!(blocked.is_err(), "Provider A should be full at 2 permits");

        // Provider B should still be available.
        let b_permit = timeout(
            Duration::from_millis(30),
            g.acquire_llm_request("provider_b"),
        )
        .await;
        assert!(
            b_permit.is_ok(),
            "Provider B should not be blocked by provider A"
        );

        crate::state::reset_state();
    }

    /// Cancellation of a queued LLM request works correctly.
    #[tokio::test]
    async fn test_llm_request_cancellable() {
        let _guard = crate::state::lock_test_global_state().await;
        // Opt-in cap (#3496): cap test_provider at 2 so the 3rd request
        // queues on the semaphore and can be cancelled there.
        install_settings_service_configs(serde_json::json!({
            "test_provider": { "maxConcurrentRequests": 2 }
        }))
        .await;

        let g = Arc::new(gate());

        // Fill the 2 slots.
        let mut permits = Vec::new();
        for _ in 0..2 {
            permits.push(g.acquire_llm_request("test_provider").await.unwrap());
        }

        let token = CancellationToken::new();
        let token_clone = token.clone();
        let g_clone = Arc::clone(&g);

        let waiter = tokio::spawn(async move {
            g_clone
                .acquire_llm_request_cancellable("test_provider", &token_clone)
                .await
        });

        // The waiter first reads its cap from the settings repo, then parks
        // on the full semaphore. Both slots are held, so once the in-memory
        // settings read is done the waiter cannot finish — it is queued.
        // Give the read time to complete, then assert the waiter is still
        // running so the cancel lands on the queued-on-semaphore path
        // (#3498 G1.2).
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !waiter.is_finished(),
            "waiter must still be queued while both slots are held"
        );
        token.cancel();

        let res = waiter.await.unwrap();
        let err = res.expect_err("Cancelled queued waiter must abort without getting a permit");
        assert!(
            err.contains("Cancelled while waiting"),
            "the cancel must land on the queued (semaphore-wait) branch, got: {err}"
        );

        // The semaphore is still usable: drop all permits and try again.
        drop(permits);
        let fresh = g.try_acquire_llm_request("test_provider").await;
        assert!(fresh.is_some(), "Slot must be free after cancelled waiter");

        crate::state::reset_state();
    }

    /// `parse_max_concurrent_requests` follows the spec (#3496: opt-in limit).
    #[test]
    fn test_parse_max_concurrent_requests() {
        // absent → unlimited (the default)
        assert_eq!(parse_max_concurrent_requests(None), None);
        // null → unlimited
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::Value::Null)),
            None
        );
        // positive integer → that cap
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(8))),
            Some(8)
        );
        // 0 → unlimited (no magic 0; only integers >= 1 cap)
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(0))),
            None
        );
        // negative → unlimited
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(-1))),
            None
        );
        // u64 values above u32::MAX clamp instead of truncating to 0
        // (#3484 G1.2 — a truncation to 0 would deadlock the provider).
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(4294967296_u64))),
            Some(u32::MAX)
        );
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(u64::MAX))),
            Some(u32::MAX)
        );
    }

    /// Install a fresh in-memory settings repository holding the given
    /// `serviceConfigs` row as the global one, so `effective_limit` exercises
    /// the real settings path (#3484 G1.3 / AC6).
    async fn install_settings_service_configs(value: serde_json::Value) {
        use sea_orm::{ConnectOptions, ConnectionTrait, Database, Schema};
        let mut opt = ConnectOptions::new("sqlite::memory:".to_string());
        opt.max_connections(1);
        let db = Database::connect(opt).await.expect("in-memory database");
        let schema = Schema::new(db.get_database_backend());
        let stmt = schema.create_table_from_entity(crate::entity::settings::Entity);
        db.execute(db.get_database_backend().build(&stmt))
            .await
            .expect("settings table");
        let repo = crate::repositories::SqliteSettingsRepository::new(db);
        repo.set("serviceConfigs", value)
            .await
            .expect("set serviceConfigs row");
        crate::state::set_settings_repository(repo);
    }

    /// Unlimited (`null`) mode: an explicit null limit lets every request
    /// through (#3484 G1.3 / AC6). Since #3496 the default is unlimited, but
    /// an explicit null still documents the intent.
    #[tokio::test]
    async fn test_unlimited_mode_allows_requests_beyond_four() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "unlimited_prov": { "maxConcurrentRequests": null }
        }))
        .await;

        let g = gate();
        let mut permits = Vec::new();
        for _ in 0..10 {
            permits.push(
                timeout(
                    Duration::from_millis(30),
                    g.try_acquire_llm_request("unlimited_prov"),
                )
                .await
                .expect("unlimited acquire must not block")
                .expect("unlimited permit"),
            );
        }
        // 10 concurrent permits prove null = unlimited.
        assert_eq!(permits.len(), 10);

        crate::state::reset_state();
    }

    /// A provider with no `maxConcurrentRequests` entry anywhere is unlimited
    /// by default (#3496): an absent field means unset means no cap, for both
    /// builtin (serviceConfigs) and custom (customProviders) providers.
    #[tokio::test]
    async fn test_provider_without_entry_is_unlimited() {
        let _guard = crate::state::lock_test_global_state().await;
        // serviceConfigs exists but has no entry for "unset_prov"; the
        // customProviders row does not exist at all.
        install_settings_service_configs(serde_json::json!({
            "other_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;

        let g = gate();
        let mut permits = Vec::new();
        for _ in 0..10 {
            permits.push(
                timeout(
                    Duration::from_millis(30),
                    g.try_acquire_llm_request("unset_prov"),
                )
                .await
                .expect("unset provider acquire must not block")
                .expect("unset provider permit"),
            );
        }
        permits.push(
            timeout(
                Duration::from_millis(30),
                g.try_acquire_llm_request("custom:unset_custom"),
            )
            .await
            .expect("unset custom provider acquire must not block")
            .expect("unset custom provider permit"),
        );
        assert_eq!(permits.len(), 11);

        crate::state::reset_state();
    }

    /// Dynamic limit updates take effect without restart: changing the stored
    /// limit recreates the provider semaphore on the next request, while
    /// in-flight permits on the old semaphore finish naturally (#3484 G1.3 / AC3).
    #[tokio::test]
    async fn test_dynamic_limit_update_without_restart() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "dynamic_prov": { "maxConcurrentRequests": 2 }
        }))
        .await;

        let g = gate();
        let p1 = g.acquire_llm_request("dynamic_prov").await.unwrap();
        let p2 = g.acquire_llm_request("dynamic_prov").await.unwrap();
        // Cap 2 is reached: the third request blocks.
        assert!(
            timeout(
                Duration::from_millis(30),
                g.acquire_llm_request("dynamic_prov")
            )
            .await
            .is_err(),
            "Third request must block at cap 2"
        );

        // Raise the cap to 4 without restart: the next request succeeds.
        install_settings_service_configs(serde_json::json!({
            "dynamic_prov": { "maxConcurrentRequests": 4 }
        }))
        .await;
        let p3 = timeout(
            Duration::from_millis(30),
            g.acquire_llm_request("dynamic_prov"),
        )
        .await
        .expect("raising the cap must not block")
        .unwrap();

        // Switch to unlimited: requests beyond every cap succeed.
        install_settings_service_configs(serde_json::json!({
            "dynamic_prov": { "maxConcurrentRequests": null }
        }))
        .await;
        let p4 = timeout(
            Duration::from_millis(30),
            g.acquire_llm_request("dynamic_prov"),
        )
        .await
        .expect("switching to unlimited must not block")
        .unwrap();

        drop((p1, p2, p3, p4));
        crate::state::reset_state();
    }

    // ── Session-scoped slots (#3538) ─────────────────────────────────────────

    /// A one-slot provider map holding one `Busy` session.
    fn busy_session_map(session_id: &str) -> Arc<RwLock<HashMap<String, AgentSession>>> {
        Arc::new(RwLock::new(HashMap::from([(
            session_id.to_string(),
            crate::agent::state::build_test_session(session_id),
        )])))
    }

    /// Two turns of one `Busy` workflow use **one** slot (#3538): the second
    /// call reuses the permit already on the session instead of queuing for
    /// another, and the provider stays full from everyone else's view.
    #[tokio::test]
    async fn a_busy_session_keeps_one_slot_across_its_turns() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "hold_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;
        let g = gate();
        let sessions = busy_session_map("hold-session");

        for turn in 0..2 {
            let permit = timeout(
                Duration::from_secs(2),
                ensure_session_provider_permit(
                    &g,
                    Some(&sessions),
                    "hold-session",
                    "hold_prov",
                    None,
                ),
            )
            .await
            .unwrap_or_else(|_| panic!("turn {turn} must not queue for a second slot"))
            .expect("the busy session gets its slot");
            assert!(matches!(permit, SessionProviderPermit::Session));
        }

        let active = sessions.read().await;
        let held = active.get("hold-session").expect("session");
        assert_eq!(
            held.provider_llm_permit
                .as_ref()
                .map(|permit| permit.provider_id()),
            Some("hold_prov"),
            "the session must hold the slot it acquired"
        );
        drop(active);
        assert!(
            g.try_acquire_llm_request("hold_prov").await.is_none(),
            "a limit of 1 is reached: nobody else may take a slot"
        );

        crate::state::reset_state();
    }

    /// Releasing for a blocking wait frees the slot at once: with a limit of 1,
    /// a queued session takes it during the wait, the queued flag tracks it, and
    /// the first session takes its slot back lazily before its next call.
    #[tokio::test]
    async fn releasing_for_a_wait_lets_another_session_use_the_provider() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "wait_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;
        let g = Arc::new(gate());
        let sessions = Arc::new(RwLock::new(HashMap::from([
            (
                "waiting-session".to_string(),
                crate::agent::state::build_test_session("waiting-session"),
            ),
            (
                "other-session".to_string(),
                crate::agent::state::build_test_session("other-session"),
            ),
        ])));

        ensure_session_provider_permit(&g, Some(&sessions), "waiting-session", "wait_prov", None)
            .await
            .expect("the first session gets the only slot");

        // The second session must queue behind it.
        let queued = {
            let gate = Arc::clone(&g);
            let sessions = Arc::clone(&sessions);
            tokio::spawn(async move {
                ensure_session_provider_permit(
                    &gate,
                    Some(&sessions),
                    "other-session",
                    "wait_prov",
                    None,
                )
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            !queued.is_finished(),
            "the second session must queue while the only slot is held"
        );
        assert!(
            sessions
                .read()
                .await
                .get("other-session")
                .expect("session")
                .waiting_for_slot,
            "a queued session must report waitingForSlot"
        );

        // The first session blocks on a wait (approval, askUser, child, process):
        // its slot is free, so the queued session gets it.
        release_session_provider_permit_for_wait(&sessions, "waiting-session").await;
        let permit = timeout(Duration::from_secs(2), queued)
            .await
            .expect("the queued session must wake when the slot is released")
            .expect("task")
            .expect("slot");
        assert!(matches!(permit, SessionProviderPermit::Session));
        assert!(
            !sessions
                .read()
                .await
                .get("other-session")
                .expect("session")
                .waiting_for_slot,
            "the queued flag is cleared once the slot is held"
        );

        // The waiting session only takes a slot again at its next LLM call, and
        // that call now queues behind the other holder.
        assert!(
            timeout(
                Duration::from_millis(50),
                ensure_session_provider_permit(
                    &g,
                    Some(&sessions),
                    "waiting-session",
                    "wait_prov",
                    None
                )
            )
            .await
            .is_err(),
            "one slot per provider: the next call of the first session queues"
        );

        crate::state::reset_state();
    }

    /// A session that is not `Busy` (manual `/compact` on an idle session) only
    /// gets a local RAII permit: nothing is attached, and the permit frees the
    /// slot when it drops.
    #[tokio::test]
    async fn a_non_busy_session_holds_a_local_permit_only() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "compact_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;
        let g = gate();
        let mut idle = crate::agent::state::build_test_session("idle-session");
        idle.metadata.status = SessionStatus::Idle;
        let sessions = Arc::new(RwLock::new(HashMap::from([(
            "idle-session".to_string(),
            idle,
        )])));
        let unknown_sessions = Arc::new(RwLock::new(HashMap::new()));

        for (label, map) in [
            ("idle session", Some(&sessions)),
            ("unloaded session", Some(&unknown_sessions)),
            ("no session map", None),
        ] {
            let permit =
                ensure_session_provider_permit(&g, map, "idle-session", "compact_prov", None)
                    .await
                    .unwrap_or_else(|error| panic!("{label} must get a local permit: {error:?}"));
            assert!(
                matches!(permit, SessionProviderPermit::Local(_)),
                "{label} must not attach its permit"
            );
            assert!(
                g.try_acquire_llm_request("compact_prov").await.is_none(),
                "{label}: the local permit is held for the call"
            );
            drop(permit);
            assert!(
                g.try_acquire_llm_request("compact_prov").await.is_some(),
                "{label}: dropping the local permit frees the slot"
            );
        }
        assert!(
            sessions
                .read()
                .await
                .get("idle-session")
                .expect("session")
                .provider_llm_permit
                .is_none(),
            "a non-busy session never stores a permit"
        );

        crate::state::reset_state();
    }

    /// A provider change (fallback, mid-session `update_session_config`) drops
    /// the old slot before taking the new one: never two permits at once.
    #[tokio::test]
    async fn a_provider_switch_swaps_the_slot_instead_of_doubling_it() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "first_prov": { "maxConcurrentRequests": 1 },
            "second_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;
        let g = gate();
        let sessions = busy_session_map("switch-session");

        ensure_session_provider_permit(&g, Some(&sessions), "switch-session", "first_prov", None)
            .await
            .expect("primary slot");
        ensure_session_provider_permit(&g, Some(&sessions), "switch-session", "second_prov", None)
            .await
            .expect("fallback slot");

        {
            let active = sessions.read().await;
            assert_eq!(
                active
                    .get("switch-session")
                    .expect("session")
                    .provider_llm_permit
                    .as_ref()
                    .map(|permit| permit.provider_id()),
                Some("second_prov"),
                "the session now holds the fallback provider's slot"
            );
        }
        assert!(
            g.try_acquire_llm_request("first_prov").await.is_some(),
            "the primary provider's slot was released before the swap"
        );
        assert!(
            g.try_acquire_llm_request("second_prov").await.is_none(),
            "the fallback provider's slot is held"
        );

        crate::state::reset_state();
    }

    /// A cancelled queued acquire reports [`ProviderSlotError::Cancelled`] so the
    /// caller can end the turn quietly, and it stores no permit.
    #[tokio::test]
    async fn a_cancelled_acquire_reports_cancelled_and_stores_nothing() {
        let _guard = crate::state::lock_test_global_state().await;
        install_settings_service_configs(serde_json::json!({
            "cancel_prov": { "maxConcurrentRequests": 1 }
        }))
        .await;
        let g = gate();
        let held = g.acquire_llm_request("cancel_prov").await.expect("holder");
        let sessions = busy_session_map("cancel-session");
        {
            let mut active = sessions.write().await;
            let session = active.get_mut("cancel-session").expect("session");
            session.cancellation_token.cancel();
        }

        let error = ensure_session_provider_permit(
            &g,
            Some(&sessions),
            "cancel-session",
            "cancel_prov",
            None,
        )
        .await
        .expect_err("a cancelled session must not get a slot");
        assert_eq!(
            error,
            ProviderSlotError::Cancelled(error.message().to_string())
        );
        assert_eq!(error.code(), SLOT_CANCELLED_CODE);
        assert!(
            sessions
                .read()
                .await
                .get("cancel-session")
                .expect("session")
                .provider_llm_permit
                .is_none(),
            "no permit is attached to a cancelled session"
        );
        drop(held);

        crate::state::reset_state();
    }
}
