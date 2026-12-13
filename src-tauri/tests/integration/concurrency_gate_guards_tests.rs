use std::sync::Arc;
use std::time::Duration;

use tauri_mcp_agent_lib::agent::concurrency::ConcurrencyGate;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn llm_request_cancel_while_queued_aborts() {
    let gate = Arc::new(ConcurrencyGate::new(10, 20));
    // Default limit is 4 without a settings repo — fill it.
    let mut held = Vec::new();
    for _ in 0..4 {
        held.push(
            gate.acquire_llm_request("openai")
                .await
                .expect("fill provider slots"),
        );
    }

    let token = CancellationToken::new();
    let (started_tx, started_rx) = oneshot::channel::<()>();
    let gate_clone = Arc::clone(&gate);
    let token_clone = token.clone();
    let waiter = tokio::spawn(async move {
        let _ = started_tx.send(());
        gate_clone
            .acquire_llm_request_cancellable("openai", &token_clone)
            .await
    });

    started_rx.await.expect("waiter started");
    // Give the waiter time to park on the semaphore.
    tokio::task::yield_now().await;
    token.cancel();

    let result = timeout(Duration::from_secs(5), waiter)
        .await
        .expect("cancelled waiter must finish")
        .expect("join");
    assert!(
        result.is_err(),
        "queued LLM acquire must abort on cancellation"
    );
    drop(held);
}
