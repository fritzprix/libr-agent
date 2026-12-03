//! Behavior lock for GUI startup hosting its own backend (#2853).
//!
//! These tests drive the extracted startup sequence instead of grepping
//! source text: the HTTP bind runs first, recovery and the scheduler start
//! only after the bind succeeds (#2823), the own-record publish wait runs
//! last and fails startup when it fails, and the second-GUI refusal is
//! classified for the user-facing dialog (#2863 G1.1/G1.2).

use super::{run_gui_host_startup, run_startup_recovery};
use crate::server::readiness::RecoveryState;
use std::sync::{Arc, Mutex};

fn bind_ok(
    steps: Arc<Mutex<Vec<&'static str>>>,
) -> impl std::future::Future<Output = Result<u16, String>> {
    async move {
        steps.lock().unwrap().push("bind");
        Ok(3030u16)
    }
}

fn bind_err(
    steps: Arc<Mutex<Vec<&'static str>>>,
) -> impl std::future::Future<Output = Result<u16, String>> {
    async move {
        steps.lock().unwrap().push("bind");
        Err("Failed to bind HTTP server on port range 3030..3040".to_string())
    }
}

fn wait_ok(
    steps: Arc<Mutex<Vec<&'static str>>>,
) -> impl std::future::Future<Output = Result<(), String>> {
    async move {
        steps.lock().unwrap().push("wait");
        Ok(())
    }
}

fn wait_err(
    steps: Arc<Mutex<Vec<&'static str>>>,
) -> impl std::future::Future<Output = Result<(), String>> {
    async move {
        steps.lock().unwrap().push("wait");
        Err("HTTP server did not publish this process's backend record".to_string())
    }
}

fn recorder(steps: Arc<Mutex<Vec<&'static str>>>, name: &'static str) -> impl FnOnce() {
    move || {
        steps.lock().unwrap().push(name);
    }
}

/// Recovery as a future (#3210): records start and end so the tests can pin
/// that the scheduler starts only after recovery has ended, not merely after
/// it began. The yield lets a scheduler started too early slip ahead.
fn async_recorder(
    steps: Arc<Mutex<Vec<&'static str>>>,
    start: &'static str,
    end: &'static str,
) -> impl std::future::Future<Output = ()> {
    async move {
        steps.lock().unwrap().push(start);
        tokio::task::yield_now().await;
        steps.lock().unwrap().push(end);
    }
}

fn steps_of(run: &Arc<Mutex<Vec<&'static str>>>) -> Vec<&'static str> {
    run.lock().unwrap().clone()
}

#[tokio::test]
async fn failed_bind_skips_recovery_scheduler_and_publish_wait() {
    // #2823: a refused or failed bind must not leave an executor running.
    let steps = Arc::new(Mutex::new(Vec::new()));
    let result = run_gui_host_startup(
        bind_err(steps.clone()),
        async_recorder(steps.clone(), "recovery-start", "recovery-end"),
        recorder(steps.clone(), "scheduler"),
        wait_err(steps.clone()),
    )
    .await;
    assert!(result.is_err(), "a failed bind fails the sequence");
    assert_eq!(
        steps_of(&steps),
        vec!["bind"],
        "recovery, scheduler and the publish wait must not start after a failed bind"
    );
}

#[tokio::test]
async fn successful_bind_runs_recovery_then_scheduler_then_publish_wait() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let result = run_gui_host_startup(
        bind_ok(steps.clone()),
        async_recorder(steps.clone(), "recovery-start", "recovery-end"),
        recorder(steps.clone(), "scheduler"),
        wait_ok(steps.clone()),
    )
    .await;
    assert!(
        result.is_ok(),
        "bind + recovery + scheduler + live record succeeds"
    );
    assert_eq!(
        steps_of(&steps),
        vec!["bind", "recovery-start", "recovery-end", "scheduler", "wait"],
        "the startup order is bind first, then recovery to completion, the scheduler, publish wait (#3210)"
    );
}

#[tokio::test]
async fn failed_publish_wait_fails_startup_after_started_steps() {
    let steps = Arc::new(Mutex::new(Vec::new()));
    let result = run_gui_host_startup(
        bind_ok(steps.clone()),
        async_recorder(steps.clone(), "recovery-start", "recovery-end"),
        recorder(steps.clone(), "scheduler"),
        wait_err(steps.clone()),
    )
    .await;
    assert!(
        result.is_err(),
        "setup must fail when this process never publishes a live record"
    );
    assert_eq!(
        steps_of(&steps),
        vec![
            "bind",
            "recovery-start",
            "recovery-end",
            "scheduler",
            "wait"
        ],
    );
}

#[tokio::test]
async fn startup_recovery_skips_when_another_backend_is_live() {
    // #2855 G2.1: deleting the guard must fail this test.
    let recovered = Arc::new(Mutex::new(false));
    let marked = Arc::new(Mutex::new(None));
    let recovered_flag = recovered.clone();
    let marked_slot = marked.clone();

    run_startup_recovery(
        true,
        || async move {
            *recovered_flag.lock().unwrap() = true;
            Ok(())
        },
        |state| *marked_slot.lock().unwrap() = Some(state),
    )
    .await;

    assert!(
        !*recovered.lock().unwrap(),
        "recover must not run when another backend is live"
    );
    assert_eq!(
        *marked.lock().unwrap(),
        Some(RecoveryState::Skipped),
        "skip must mark RecoveryState::Skipped"
    );
}

#[tokio::test]
async fn startup_recovery_runs_when_sole_backend() {
    let recovered = Arc::new(Mutex::new(false));
    let marked = Arc::new(Mutex::new(None));
    let recovered_flag = recovered.clone();
    let marked_slot = marked.clone();

    run_startup_recovery(
        false,
        || async move {
            *recovered_flag.lock().unwrap() = true;
            Ok(())
        },
        |state| *marked_slot.lock().unwrap() = Some(state),
    )
    .await;

    assert!(*recovered.lock().unwrap(), "sole backend must call recover");
    assert_eq!(
        *marked.lock().unwrap(),
        Some(RecoveryState::Ok),
        "successful recover marks Ok"
    );
}
