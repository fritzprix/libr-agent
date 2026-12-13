/// Per-provider LLM request concurrency and process execution limits.
///
/// LLM requests acquire a permit for the target `provider_id` immediately
/// before the HTTP call and drop it on completion, error, or cancellation.
/// Each provider has its own semaphore so unrelated providers never block
/// each other.
///
/// Process concurrency (shell / code tool execution) is global and unchanged:
///   - `active_process`: processes actively running.
///   - `suspended_process`: processes blocked on `pollProcess`.
use crate::agent::state::AgentSession;
use crate::repositories::settings_repository::SettingsRepository;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{OwnedSemaphorePermit, RwLock, Semaphore};
use tokio_util::sync::CancellationToken;

/// Default per-provider LLM request concurrency when the setting is unset.
pub const DEFAULT_MAX_CONCURRENT_REQUESTS: u32 = 4;
pub const DEFAULT_MAX_ACTIVE_PROCESSES: u32 = 10;
pub const DEFAULT_MAX_SUSPENDED_PROCESSES: u32 = 20;

/// A held LLM request permit for a specific provider.
/// Dropping it returns the slot to that provider's semaphore.
#[derive(Debug)]
pub struct LlmRequestPermit {
    _permit: OwnedSemaphorePermit,
}

impl LlmRequestPermit {
    fn new(permit: OwnedSemaphorePermit) -> Self {
        Self { _permit: permit }
    }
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
        Ok(LlmRequestPermit::new(permit))
    }

    /// Try to acquire a per-provider LLM request permit without blocking.
    pub async fn try_acquire_llm_request(&self, provider_id: &str) -> Option<LlmRequestPermit> {
        let semaphore = self.provider_semaphore(provider_id).await;
        semaphore
            .try_acquire_owned()
            .ok()
            .map(LlmRequestPermit::new)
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
                    .map(LlmRequestPermit::new)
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

/// Read the `maxConcurrentRequests` for a provider from the settings store.
///
/// Resolution order:
/// 1. `custom:<id>` → look up in `customProviders[]`.
/// 2. Builtin provider → look up in `serviceConfigs[provider]`.
///
/// Returns:
///  - `Some(n)` where n >= 1: enabled with that cap
///  - `None`: unlimited (the field was explicitly `null`)
///  - Falls back to `Some(DEFAULT_MAX_CONCURRENT_REQUESTS)` when the field is
///    absent or the settings row is missing.
async fn read_provider_max_concurrent_requests(provider_id: &str) -> Option<u32> {
    let repo = match crate::state::try_get_settings_repository() {
        Some(r) => r,
        // No settings repository (e.g. tests): use the safe default.
        None => return Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
    };

    if let Some(custom_id) = provider_id.strip_prefix("custom:") {
        let row = match repo.get("customProviders").await {
            Ok(Some(r)) => r,
            _ => return Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
        };
        let providers: Vec<serde_json::Value> = match serde_json::from_str(&row.value) {
            Ok(v) => v,
            Err(_) => return Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
        };
        for entry in &providers {
            if entry.get("id").and_then(|v| v.as_str()) == Some(custom_id) {
                return parse_max_concurrent_requests(entry.get("maxConcurrentRequests"));
            }
        }
        return Some(DEFAULT_MAX_CONCURRENT_REQUESTS);
    }

    let row = match repo.get("serviceConfigs").await {
        Ok(Some(r)) => r,
        _ => return Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
    };
    let configs: serde_json::Value = match serde_json::from_str(&row.value) {
        Ok(v) => v,
        Err(_) => return Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
    };
    match configs.get(provider_id) {
        Some(provider_config) => {
            parse_max_concurrent_requests(provider_config.get("maxConcurrentRequests"))
        }
        None => Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
    }
}

/// Interpret the `maxConcurrentRequests` JSON value.
///  - absent (None)   → `Some(DEFAULT_MAX_CONCURRENT_REQUESTS)` (default)
///  - null             → `None` (unlimited)
///  - integer >= 1     → `Some(n)`
fn parse_max_concurrent_requests(value: Option<&serde_json::Value>) -> Option<u32> {
    match value {
        None => Some(DEFAULT_MAX_CONCURRENT_REQUESTS),
        Some(serde_json::Value::Null) => None,
        Some(v) => {
            let n = v.as_u64().unwrap_or(0);
            if n >= 1 {
                Some(n as u32)
            } else {
                Some(DEFAULT_MAX_CONCURRENT_REQUESTS)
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
        // With no settings repo, effective_limit falls back to default (4).
        let g = gate();

        // Fill up permits for a fake provider by acquiring multiple.
        // Since no settings repo is available, the limit defaults to 4.
        let mut permits = Vec::new();
        for _ in 0..4 {
            permits.push(g.acquire_llm_request("provider_a").await.unwrap());
        }

        // Provider A is full: 5th should block.
        let blocked = timeout(
            Duration::from_millis(30),
            g.acquire_llm_request("provider_a"),
        )
        .await;
        assert!(blocked.is_err(), "Provider A should be full at 4 permits");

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
    }

    /// Cancellation of a queued LLM request works correctly.
    #[tokio::test]
    async fn test_llm_request_cancellable() {
        let g = Arc::new(gate());

        // Fill the default 4 slots.
        let mut permits = Vec::new();
        for _ in 0..4 {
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

        tokio::task::yield_now().await;
        token.cancel();

        let res = waiter.await.unwrap();
        assert!(
            res.is_err(),
            "Cancelled queued waiter must abort without getting a permit"
        );

        // The semaphore is still usable: drop all permits and try again.
        drop(permits);
        let fresh = g.try_acquire_llm_request("test_provider").await;
        assert!(fresh.is_some(), "Slot must be free after cancelled waiter");
    }

    /// `parse_max_concurrent_requests` follows the spec.
    #[test]
    fn test_parse_max_concurrent_requests() {
        // absent → default
        assert_eq!(
            parse_max_concurrent_requests(None),
            Some(DEFAULT_MAX_CONCURRENT_REQUESTS)
        );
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
        // 0 → default (no magic 0)
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(0))),
            Some(DEFAULT_MAX_CONCURRENT_REQUESTS)
        );
        // negative → default
        assert_eq!(
            parse_max_concurrent_requests(Some(&serde_json::json!(-1))),
            Some(DEFAULT_MAX_CONCURRENT_REQUESTS)
        );
    }
}
