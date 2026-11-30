//! Per-session workflow-execution ids (issue #3131): explicit terminate
//! invalidates the session's current execution so late tool dispatches
//! carrying the terminated execution's id are rejected no matter when they
//! reach dispatch, while the session itself stays usable — a new message
//! starts a new execution whose dispatches pass.

use super::*;
use std::time::{Duration, Instant};

/// Explicit terminate must bump the session's workflow-execution id so a
/// dispatch that captured the id before teardown fails its re-check. The
/// session itself is NOT fenced: a dispatch that starts after terminate
/// captures the new id and must pass.
#[tokio::test]
async fn terminate_bumps_execution_id_and_new_dispatches_pass() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "terminate-exec-id-bump";

    insert_test_session(manager, session_id).await;

    let before = manager.session_execution(session_id).await;
    let killed = manager.terminate_session_resources(session_id).await;
    assert_eq!(killed, 0, "no proxy means no killable resources");
    assert!(
        manager.get_proxy(session_id).await.is_none(),
        "terminate must not create a proxy"
    );
    let after = manager.session_execution(session_id).await;
    assert!(
        after > before,
        "terminate must invalidate the current execution (before={before}, after={after})"
    );

    // A dispatch that starts after terminate belongs to a new execution and
    // must work: terminate invalidates, it does not fence (issue #3131).
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("a post-terminate dispatch must succeed");
    assert!(manager.get_proxy(session_id).await.is_some());
}

/// Terminate is idempotent: repeating it keeps bumping invalidations and
/// never leaves the session unusable.
#[tokio::test]
async fn terminate_is_idempotent_and_session_stays_usable() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "terminate-idempotent";

    insert_test_session(manager, session_id).await;

    // A normal tool call lazily creates the builtin proxy.
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("first call_tool should succeed");
    assert!(manager.get_proxy(session_id).await.is_some());

    // Force-stop resources through the product terminate+teardown pair,
    // twice (idempotent).
    let killed = manager.terminate_session_resources(session_id).await;
    assert_eq!(killed, 0, "playbook server owns no processes");
    manager.destroy_proxy(session_id).await;
    let killed_again = manager.terminate_session_resources(session_id).await;
    assert_eq!(killed_again, 0, "terminate must be idempotent");
    manager.destroy_proxy(session_id).await;

    // The session works again for new dispatches.
    for _ in 0..3 {
        manager
            .call_tool(session_id, "playbook__listPlaybooks", json!({}))
            .await
            .expect("call_tool must keep working after terminate");
    }
}

/// Execution ids are keyed by session id: terminating one session must not
/// invalidate a bystander session's execution.
#[tokio::test]
async fn execution_ids_are_session_scoped() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let terminated = "exec-target";
    let other = "exec-bystander";

    insert_test_session(manager, terminated).await;
    insert_test_session(manager, other).await;

    manager
        .call_tool(other, "playbook__listPlaybooks", json!({}))
        .await
        .expect("bystander call_tool should succeed");
    let bystander_before = manager.session_execution(other).await;

    manager.terminate_session_resources(terminated).await;

    assert_eq!(
        manager.session_execution(other).await,
        bystander_before,
        "terminating one session must not bump another session's execution id"
    );
    manager
        .call_tool(other, "playbook__listPlaybooks", json!({}))
        .await
        .expect("other session must be unaffected");
}

/// Soft cancel (Stop/cancel_workflow) must never invalidate the execution:
/// the workflow keeps running after a stopped tool, so its session and its
/// already-captured dispatches stay valid.
#[tokio::test]
async fn soft_cancel_does_not_bump_execution_id() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "cancel-never-invalidates";

    insert_test_session(manager, session_id).await;

    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("setup call_tool should succeed");
    let before = manager.session_execution(session_id).await;

    manager
        .kill_session_processes(session_id)
        .await
        .expect("soft cancel must succeed");

    assert_eq!(
        manager.session_execution(session_id).await,
        before,
        "soft cancel must not invalidate the running execution"
    );
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("tools must keep working after a soft cancel");
}

/// A terminated session must be wakeable again: automatic wakes route through
/// `ensure_proxy_exists`, and #3131 removed the fence refusal there — stale
/// dispatch rejection is the dispatch-time execution check's job, not the
/// wake path's. This is what lets a recurring SESSION callback start a new
/// workflow after the user terminated the session.
#[tokio::test]
async fn wake_after_terminate_is_allowed() {
    use crate::agent::workflow::start::ensure_proxy_exists;

    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "wake-after-terminate";

    insert_test_session(manager, session_id).await;

    // Not terminated yet: an ordinary wake passes and may create the proxy.
    ensure_proxy_exists(manager, None, session_id)
        .await
        .expect("a live session must be wakeable");

    // The real terminate path force-stops resources and then tears the proxy
    // down; a later wake must be able to recreate the proxy.
    manager.terminate_session_resources(session_id).await;
    manager.destroy_proxy(session_id).await;
    assert!(manager.get_proxy(session_id).await.is_none());

    ensure_proxy_exists(manager, None, session_id)
        .await
        .expect("a wake after terminate must start the new execution");
    assert!(manager.get_proxy(session_id).await.is_some());
}

/// Deterministically parks one lazy builtin-proxy creation for `session_id`
/// and starts a `call_tool` that reaches it. Waits until creation is parked
/// inside the creation guard (after the double-check), then returns the
/// dispatch task and the release signal, so the test can terminate while
/// creation is in-flight (issue #3131).
async fn start_held_lazy_creation(
    manager: &Arc<MCPServiceProxyManager>,
    session_id: &'static str,
) -> (
    tokio::task::JoinHandle<Result<crate::mcp::types::MCPResponse, String>>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    manager
        .lazy_creation_holds
        .lock()
        .await
        .insert(session_id.to_string(), (ready_tx, release_rx));

    let calling_manager = manager.clone();
    let task = tokio::spawn(async move {
        calling_manager
            .call_tool(session_id, "playbook__listPlaybooks", json!({}))
            .await
    });
    ready_rx.await.expect("creation must reach the hold");
    (task, release_tx)
}

/// Issue #3131 acceptance: explicit terminate while a lazy proxy creation is
/// in-flight must reject that dispatch when it resumes — the parked creation
/// may not hand a tool call to instances after the execution it belongs to
/// was terminated.
#[tokio::test]
async fn terminate_during_inflight_lazy_creation_rejects_the_dispatch() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "terminate-during-creation";

    insert_test_session(manager, session_id).await;

    let (task, release) = start_held_lazy_creation(manager, session_id).await;

    let killed = manager.terminate_session_resources(session_id).await;
    assert_eq!(killed, 0, "no proxy finished yet, nothing to kill");

    release.send(()).expect("release the parked creation");
    let error = task
        .await
        .expect("creation task must not panic")
        .expect_err("in-flight dispatch must be rejected after terminate");
    assert!(
        error.contains("terminated or restarted"),
        "unexpected rejection: {error}"
    );

    // The session itself stays usable: a NEW dispatch captures the current
    // execution id and passes.
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("new dispatch after terminate must succeed");
}

/// A new execution beginning while the stale dispatch is still parked must
/// STILL reject it: the captured id no longer matches the live one, and a
/// later execution start cannot validate a dispatch from the terminated one.
#[tokio::test]
async fn new_execution_after_terminate_still_rejects_inflight_dispatch() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "new-exec-after-terminate-during-creation";

    insert_test_session(manager, session_id).await;

    let (task, release) = start_held_lazy_creation(manager, session_id).await;

    manager.terminate_session_resources(session_id).await;
    // An explicit message starts a new execution before creation resumes.
    manager.begin_session_execution(session_id).await;

    release.send(()).expect("release the parked creation");
    let error = task
        .await
        .expect("creation task must not panic")
        .expect_err("dispatch that captured a stale execution id must be rejected");
    assert!(
        error.contains("terminated or restarted"),
        "unexpected rejection: {error}"
    );

    // The new execution's own dispatches pass.
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("new execution's dispatch must succeed");
}

/// G1.1 (gatekeeper round 1): the stale dispatch must be rejected even when
/// it ENTERS only after the terminate. Entry-capture semantics would read
/// the post-terminate id here and pass; carrying the id captured at
/// execution start rejects it at entry instead. The harder variant is also
/// covered: entering after a NEW execution has already started — the new
/// execution's live id must not validate the old execution's dispatch, and
/// the rejected dispatch must not recreate the proxy.
#[tokio::test]
async fn stale_execution_carrying_id_is_rejected_when_it_enters_after_terminate() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "stale-carry-enters-after-terminate";

    insert_test_session(manager, session_id).await;

    // Execution E1 begins: an explicit entry stores this id on the session
    // and the execution's tool batch carries it to dispatch.
    let e1 = manager.begin_session_execution(session_id).await;

    // Terminate lands while the batch is parked in a hook/approval await,
    // then a new execution starts. Only NOW does the stale batch's dispatch
    // reach dispatch, still carrying E1.
    manager.terminate_session_resources(session_id).await;
    let e2 = manager.begin_session_execution(session_id).await;
    assert!(e2 > e1, "a new execution must bump the id");

    let error = manager
        .call_tool_with_execution(session_id, e1, "playbook__listPlaybooks", json!({}))
        .await
        .expect_err("a dispatch carrying the terminated execution's id must be rejected on entry");
    assert!(
        error.contains("terminated or restarted"),
        "unexpected rejection: {error}"
    );
    assert!(
        manager.get_proxy(session_id).await.is_none(),
        "the rejected stale dispatch must not recreate the proxy"
    );

    // The new execution's own dispatch carries E2 and passes.
    manager
        .call_tool_with_execution(session_id, e2, "playbook__listPlaybooks", json!({}))
        .await
        .expect("the live execution's dispatch must succeed");
}

// ── Real process teardown (Linux + macOS + Windows) ────────────────────────
//
// These tests spawn real OS processes through the production tool path and
// verify that explicit terminate really removes them. Issue #2633 requires
// this evidence on every supported platform, so the helpers are cross-platform:
// only the spawn command string differs (bash on unix, the PowerShell wrapper
// on Windows), while liveness uses the same production check as teardown.

// These probes wait on real OS process startup and teardown under the
// fully-parallel lib suite (1100+ tests on shared CI runners). A fixed 15 s
// grace proved too tight under scheduling/process-table starvation spikes
// (issue #2713 G3.1: intermittent "never reported its pid" panics while the
// same test passes in isolation in ~0.2 s). Generous deadlines keep the
// assertion honest — a genuinely stuck spawn still fails — without flaking.
const OS_PROCESS_GRACE: Duration = Duration::from_secs(90);

/// The child writes its own pid here. On unix the shell `exec`s the final
/// command, so a command-line marker (`pgrep -f`) would be exec'd away; the
/// pid file survives and identifies exactly the process teardown must kill.
/// On Windows the pid file holds the PowerShell wrapper's own `$PID`.
fn marker_pid_file(session_id: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("issue2633-{}.pid", session_id))
}

/// Same liveness check `force_kill_process_tree` uses, so "dead" here means
/// exactly what teardown considers dead.
pub(super) fn pid_alive(pid: u32) -> bool {
    crate::utils::process::process_is_alive(pid).unwrap_or(false)
}

pub(super) async fn wait_for_pid_death(pid: u32) -> bool {
    let deadline = Instant::now() + OS_PROCESS_GRACE;
    while Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// Spawns a real background process through `workspace__spawnProcess` and
/// returns its OS pid once the child has reported it.
pub(super) async fn spawn_real_process(manager: &MCPServiceProxyManager, session_id: &str) -> u32 {
    let pid_file = marker_pid_file(session_id);
    let _ = std::fs::remove_file(&pid_file);

    // Unix: the shell reports its own `$$` and `exec`s into `sleep`, so the
    // reported pid is exactly the process teardown must remove.
    // Windows: the command runs inside the production PowerShell wrapper;
    // `$PID` is that wrapper (the directly spawned child), and `Start-Sleep`
    // keeps it alive in-process until teardown kills the tree.
    #[cfg(unix)]
    let command = format!("echo $$ > '{}' && sleep 60", pid_file.display());
    #[cfg(windows)]
    let command = format!(
        "$PID | Out-File -Encoding ascii '{}'; Start-Sleep -Seconds 60",
        pid_file.display()
    );

    within(
        &format!("spawnProcess probe for {session_id}"),
        manager.call_tool(
            session_id,
            "workspace__spawnProcess",
            json!({
                "command": command,
                "name": "teardown-probe",
            }),
        ),
    )
    .await
    .expect("spawnProcess should succeed");

    let deadline = Instant::now() + OS_PROCESS_GRACE;
    loop {
        if let Ok(content) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = content.trim().parse::<u32>() {
                let _ = std::fs::remove_file(&pid_file);
                assert!(
                    pid_alive(pid),
                    "the spawned process ({pid}) should be running before teardown"
                );
                return pid;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the spawned process never reported its pid via {}",
            pid_file.display()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Issue #2633 acceptance: explicit terminate must force-stop the session's
/// real spawned processes through production code. Issue #3131: afterwards
/// the session is NOT fenced — the next execution's work passes normally.
#[tokio::test]
async fn terminate_kills_real_session_processes_and_session_stays_usable() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "terminate-kills-real-process";

    insert_test_session(manager, session_id).await;

    let child_pid = spawn_real_process(manager, session_id).await;

    let killed = within(
        "terminate_session_resources (real process probe)",
        manager.terminate_session_resources(session_id),
    )
    .await;
    assert!(
        killed >= 1,
        "terminate must count the real spawned process, got {killed}"
    );

    assert!(
        wait_for_pid_death(child_pid).await,
        "process {child_pid} still alive after terminate"
    );

    // The session is usable again for a new execution (#3131): a fresh
    // dispatch passes instead of being fence-refused.
    manager
        .call_tool(session_id, "playbook__listPlaybooks", json!({}))
        .await
        .expect("a dispatch from after terminate must succeed");
}

/// Issue #2633: teardown is session-scoped for real processes too — another
/// session's live process must survive.
#[tokio::test]
async fn terminate_does_not_kill_another_sessions_processes() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let target = "process-target";
    let bystander = "process-bystander";

    insert_test_session(manager, target).await;
    insert_test_session(manager, bystander).await;

    let target_pid = spawn_real_process(manager, target).await;
    let bystander_pid = spawn_real_process(manager, bystander).await;

    within(
        "terminate_session_resources (target)",
        manager.terminate_session_resources(target),
    )
    .await;

    assert!(
        wait_for_pid_death(target_pid).await,
        "target process {target_pid} must be gone after teardown"
    );
    assert!(
        pid_alive(bystander_pid),
        "another session's process ({bystander_pid}) must survive teardown"
    );

    // Cleanup so the test does not leave a 60s sleep behind.
    within(
        "terminate_session_resources (bystander cleanup)",
        manager.terminate_session_resources(bystander),
    )
    .await;
    assert!(
        wait_for_pid_death(bystander_pid).await,
        "cleanup terminate must remove the bystander process {bystander_pid}"
    );
}

/// Issue #2652: explicit terminate must remove every owned descendant of a
/// spawned process, not just the tracked wrapper. Reported shape: a bash
/// wrapper (its own process group, created by the isolation manager) with a
/// long-lived `sleep` child. The reported build killed the wrapper and the
/// child survived holding the dead wrapper's PGID. The Windows shape below
/// mirrors this: a PowerShell wrapper (`$PID`) with a hidden `ping.exe`
/// descendant held open by `Wait-Process`.
#[tokio::test]
async fn terminate_kills_spawn_process_descendants_not_only_the_wrapper() {
    let harness = create_test_harness().await;
    let manager = &harness.manager;
    let session_id = "terminate-kills-descendants";

    insert_test_session(manager, session_id).await;

    let pids_file = std::env::temp_dir().join(format!("issue2652-{}.pids", session_id));
    let _ = std::fs::remove_file(&pids_file);

    // Unix: bash wrapper (`$$`) with a background `sleep` child (`$!`), then
    // `wait` keeps the wrapper alive. Windows: the PowerShell wrapper reports
    // `$PID`, spawns a hidden `ping` child whose pid survives as a real tree
    // descendant, and `Wait-Process` keeps the wrapper alive.
    #[cfg(unix)]
    let command = format!(
        "w=$$; sleep 120 & c=$!; printf '%s %s\\n' \"$w\" \"$c\" > '{}'; wait",
        pids_file.display()
    );
    #[cfg(windows)]
    let command = format!(
        "$w=$PID; $c=(Start-Process -FilePath ping.exe -ArgumentList '-n','120','127.0.0.1' -WindowStyle Hidden -PassThru).Id; \"$w $c\" | Out-File -Encoding ascii '{}'; Wait-Process -Id $c",
        pids_file.display()
    );

    within(
        "spawnProcess descendant probe",
        manager.call_tool(
            session_id,
            "workspace__spawnProcess",
            json!({
                "command": command,
                "name": "descendant-probe",
            }),
        ),
    )
    .await
    .expect("spawnProcess should succeed");

    let (wrapper_pid, child_pid) = {
        let deadline = Instant::now() + OS_PROCESS_GRACE;
        loop {
            if let Ok(content) = std::fs::read_to_string(&pids_file) {
                let mut parts = content.split_whitespace();
                if let (Some(Ok(wrapper)), Some(Ok(child))) = (
                    parts.next().map(str::parse::<u32>),
                    parts.next().map(str::parse::<u32>),
                ) {
                    break (wrapper, child);
                }
            }
            assert!(
                Instant::now() < deadline,
                "the wrapper never reported wrapper+child pids via {}",
                pids_file.display()
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let _ = std::fs::remove_file(&pids_file);

    assert!(pid_alive(wrapper_pid), "wrapper must be running");
    assert!(pid_alive(child_pid), "child must be running");

    let killed = within(
        "terminate_session_resources (descendant probe)",
        manager.terminate_session_resources(session_id),
    )
    .await;
    assert!(
        killed >= 1,
        "terminate must count the spawned process, got {killed}"
    );

    assert!(
        wait_for_pid_death(wrapper_pid).await,
        "wrapper {wrapper_pid} must be gone after terminate"
    );
    assert!(
        wait_for_pid_death(child_pid).await,
        "issue #2652: descendant {child_pid} must not survive as an orphan of the killed wrapper"
    );

    // No delayed resurrection: a reparented survivor would still show up.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !pid_alive(child_pid),
        "descendant {child_pid} must stay dead"
    );
    assert!(
        !pid_alive(wrapper_pid),
        "wrapper {wrapper_pid} must stay dead"
    );
}
