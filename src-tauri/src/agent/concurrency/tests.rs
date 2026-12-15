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
        matches!(err, ProviderSlotError::Cancelled(_)),
        "the cancel must map to ProviderSlotError::Cancelled, got: {err:?}"
    );
    assert!(
        err.message().contains("Cancelled while waiting"),
        "the cancel must land on the queued (semaphore-wait) branch, got: {}",
        err.message()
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
            ensure_session_provider_permit(&g, Some(&sessions), "hold-session", "hold_prov", None),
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
        let permit = ensure_session_provider_permit(&g, map, "idle-session", "compact_prov", None)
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

    let error =
        ensure_session_provider_permit(&g, Some(&sessions), "cancel-session", "cancel_prov", None)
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

/// #3538 G1.3: a session cancelled **while queued** aborts the acquire with
/// `ProviderSlotError::Cancelled`, and the abort-safe guard clears
/// `waiting_for_slot` on the way out — the flag never survives the cancel.
#[tokio::test]
async fn a_session_cancelled_while_queued_clears_waiting_and_stores_nothing() {
    let _guard = crate::state::lock_test_global_state().await;
    install_settings_service_configs(serde_json::json!({
        "queue_prov": { "maxConcurrentRequests": 1 }
    }))
    .await;
    let g = Arc::new(gate());
    let held = g.acquire_llm_request("queue_prov").await.expect("holder");

    let sessions = busy_session_map("queue-session");
    let sessions_b = Arc::clone(&sessions);
    let g_b = Arc::clone(&g);
    let waiter = tokio::spawn(async move {
        ensure_session_provider_permit(&g_b, Some(&sessions_b), "queue-session", "queue_prov", None)
            .await
    });

    // Poll until the queued session is flagged as waiting.
    let mut waiting = false;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if sessions
            .read()
            .await
            .get("queue-session")
            .map(|s| s.waiting_for_slot)
            .unwrap_or(false)
        {
            waiting = true;
            break;
        }
    }
    assert!(
        waiting,
        "the session must be flagged while queued behind the holder"
    );

    // Cancel while queued: the acquire aborts with the cancelled code.
    sessions
        .read()
        .await
        .get("queue-session")
        .expect("session")
        .cancellation_token
        .cancel();
    let err = waiter
        .await
        .unwrap()
        .expect_err("the cancelled session must fail the acquire");
    assert!(
        matches!(err, ProviderSlotError::Cancelled(_)),
        "got: {err:?}"
    );
    assert_eq!(err.code(), SLOT_CANCELLED_CODE);
    {
        let active = sessions.read().await;
        let session = active.get("queue-session").expect("session");
        assert!(
            !session.waiting_for_slot,
            "the guard must clear the flag when the queued acquire aborts"
        );
        assert!(
            session.provider_llm_permit.is_none(),
            "no permit is attached to the cancelled session"
        );
    }

    drop(held);
    crate::state::reset_state();
}

/// #3538 G1.3: a session that stops being `Busy` **while its acquire is
/// queued** must not keep the permit — the post-acquire check fails the call
/// as cancelled and the slot returns to the gate.
#[tokio::test]
async fn a_session_paused_while_queued_returns_the_slot() {
    let _guard = crate::state::lock_test_global_state().await;
    install_settings_service_configs(serde_json::json!({
        "pause_prov": { "maxConcurrentRequests": 1 }
    }))
    .await;
    let g = Arc::new(gate());
    let held = g.acquire_llm_request("pause_prov").await.expect("holder");

    let sessions = busy_session_map("pause-session");
    let sessions_a = Arc::clone(&sessions);
    let g_a = Arc::clone(&g);
    let waiter = tokio::spawn(async move {
        ensure_session_provider_permit(&g_a, Some(&sessions_a), "pause-session", "pause_prov", None)
            .await
    });

    // Poll until the session is flagged as queued.
    let mut waiting = false;
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        if sessions
            .read()
            .await
            .get("pause-session")
            .map(|s| s.waiting_for_slot)
            .unwrap_or(false)
        {
            waiting = true;
            break;
        }
    }
    assert!(
        waiting,
        "the session must be flagged while queued behind the holder"
    );

    // The session pauses while queued (as `apply_session_status` would), then
    // the holder frees the slot: the queued acquire now completes and the
    // post-acquire check must reject it.
    sessions
        .write()
        .await
        .get_mut("pause-session")
        .expect("session")
        .metadata
        .status = SessionStatus::Paused;
    drop(held);

    let err = waiter
        .await
        .unwrap()
        .expect_err("a session that left Busy must not keep the slot");
    assert!(
        matches!(err, ProviderSlotError::Cancelled(_)),
        "got: {err:?}"
    );
    {
        let active = sessions.read().await;
        let session = active.get("pause-session").expect("session");
        assert!(
            session.provider_llm_permit.is_none(),
            "the paused session must not hold a permit"
        );
        assert!(
            !session.waiting_for_slot,
            "the guard must clear the flag on the rejected acquire"
        );
    }
    let probe = g.try_acquire_llm_request("pause_prov").await;
    assert!(probe.is_some(), "the dropped permit must return the slot");
    drop(probe);

    crate::state::reset_state();
}
