use std::sync::Arc;
use std::time::Duration;

use tauri_mcp_agent_lib::agent::concurrency::ConcurrencyGate;
use tokio::time::timeout;

#[tokio::test]
async fn process_suspend_resume_balances_slots() {
    let gate = ConcurrencyGate::new(1, 1);
    let _active = gate.acquire_active_process().await.unwrap();

    // Suspend frees the active slot for another process.
    gate.suspend_process().await.unwrap();
    let second = timeout(Duration::from_secs(2), gate.acquire_active_process())
        .await
        .expect("active slot must free after suspend")
        .unwrap();
    drop(second);

    // Resume re-takes an active slot (after we free one by dropping second).
    timeout(Duration::from_secs(2), gate.resume_process())
        .await
        .expect("resume must reclaim an active slot")
        .unwrap();
}

/// #3496: the per-provider LLM limit is opt-in. Without a settings repo the
/// default is unlimited: 10 concurrent permits for one provider never block,
/// and a second provider is unaffected. Queued-request cancellation with an
/// explicit cap stays covered by the unit test
/// `agent::concurrency::tests::test_llm_request_cancellable` (an integration
/// test cannot install a settings repo: the `state` module is private).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn llm_request_unlimited_without_settings_repo() {
    let gate = Arc::new(ConcurrencyGate::new(10, 20));
    let mut held = Vec::new();
    for _ in 0..10 {
        held.push(
            gate.acquire_llm_request("openai")
                .await
                .expect("unlimited default must not block"),
        );
    }

    // A second provider is unaffected while "openai" holds 10 permits.
    let other = timeout(
        Duration::from_secs(2),
        gate.acquire_llm_request("anthropic"),
    )
    .await
    .expect("other provider must not block")
    .expect("acquire permit for anthropic");

    drop(other);
    drop(held);
}
