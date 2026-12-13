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
/// The limit is opt-in (#3496, backward compatibility with the pre-#3482
/// unlimited behavior): an absent field, an invalid value, or a missing
/// settings row all resolve to unlimited.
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
}
