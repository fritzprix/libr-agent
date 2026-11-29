//! #3111: the command-hook runner caps stdout and stderr, so a faulty or
//! untrusted hook cannot make the app hold unbounded bytes in memory.

use super::super::handler::{read_capped, RunFailure, MAX_HOOK_OUTPUT_BYTES};
use super::lifecycle::{session, sources, switch};
use super::*;
use crate::services::hooks::lifecycle::pre_model_switch;
use serde_json::json;
use std::time::{Duration, Instant};

#[tokio::test]
async fn capped_read_keeps_every_byte_under_the_cap() {
    let data = vec![b'a'; MAX_HOOK_OUTPUT_BYTES - 1];
    let kept = read_capped(&data[..], "stdout").await.expect("under cap");
    assert_eq!(kept.len(), MAX_HOOK_OUTPUT_BYTES - 1);
}

#[tokio::test]
async fn capped_read_stops_at_the_cap_and_names_the_stream() {
    let data = vec![b'a'; MAX_HOOK_OUTPUT_BYTES + 8192];
    let msg = match read_capped(&data[..], "stderr").await {
        Ok(_) => panic!("oversized stream must not read to the end"),
        Err(RunFailure::OverLimit(msg)) => msg,
        Err(other) => panic!("expected OverLimit, got {other:?}"),
    };
    assert!(msg.contains("stderr"), "{msg}");
    assert!(msg.contains("output cap"), "{msg}");
}

/// S1.2 boundary: exactly `MAX_HOOK_OUTPUT_BYTES` is kept.
#[tokio::test]
async fn capped_read_keeps_exactly_the_cap() {
    let data = vec![b'a'; MAX_HOOK_OUTPUT_BYTES];
    let kept = read_capped(&data[..], "stdout")
        .await
        .expect("exactly the cap is kept");
    assert_eq!(kept.len(), MAX_HOOK_OUTPUT_BYTES);
}

/// S1.2 boundary: one byte over the cap is rejected.
#[tokio::test]
async fn capped_read_rejects_one_byte_over_the_cap() {
    let data = vec![b'a'; MAX_HOOK_OUTPUT_BYTES + 1];
    match read_capped(&data[..], "stderr").await {
        Ok(_) => panic!("one byte over the cap must be rejected"),
        Err(RunFailure::OverLimit(_)) => {}
        Err(other) => panic!("expected OverLimit, got {other:?}"),
    }
}

/// One command hook on `event` whose stdout is a deny decision padded to
/// roughly `pad_bytes` of `a`. The padding is a valid JSON string body, so
/// without the cap the full output would parse and the deny would apply —
/// a skipped outcome can only come from the cap.
fn padded_hook(event: &str, pad_bytes: usize) -> (TempDir, PathBuf) {
    let prefix =
        r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"a"#;
    let suffix = r#""}}"#;
    // sh: prefix, then an endless line of `a` through `tr` (so no newline
    // can land inside the JSON string), truncated to `total` bytes, then
    // the closing suffix. Powershell writes the same shape directly.
    let total = prefix.len() + pad_bytes;
    let sh = format!(
        "{{ printf '%s' '{prefix}'; yes aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa; }} | tr -d '\\n' | head -c {total}; printf '%s' '{suffix}'"
    );
    let ps = format!(
        "[Console]::Out.Write('{prefix}'); [Console]::Out.Write(('a' * {pad_bytes})); [Console]::Out.Write('{suffix}')"
    );
    let hooks_json = json!({
        "hooks": {
            event: [{
                "hooks": [{ "type": "command", "command": sh, "powershell": ps }]
            }]
        }
    })
    .to_string();
    setup_approved_plugin(&hooks_json)
}

async fn dispatch_deny(temp: &Path, root: &Path) -> HookDispatchResult {
    let sid = format!("hook-output-cap-{}", uuid::Uuid::new_v4());
    let mut params = HookEnvelopeParams::new(&sid, root.to_path_buf(), HookEvent::PreToolUse);
    params.tool_name = Some("workspace__readFile".to_string());
    dispatch_hook_event_in(
        temp,
        HookEvent::PreToolUse,
        "workspace__readFile",
        &params,
        &sid,
    )
    .await
}

/// #3111: a hook printing ~2 MiB of otherwise-valid deny JSON is stopped at
/// the cap and skipped — the decision must not apply.
#[tokio::test]
async fn command_hook_over_output_cap_is_skipped() {
    let (temp, root) = padded_hook("PreToolUse", 2 * 1024 * 1024);
    let outcome = dispatch_deny(temp.path(), &root).await;
    assert_eq!(
        outcome.decision, None,
        "over-cap hook output must be skipped, not applied"
    );
}

/// #3111 control: the same decision shape under the cap is applied, so the
/// oversized test above fails because of the size, not because command-hook
/// deny decisions never work.
#[tokio::test]
async fn command_hook_under_output_cap_applies_decision() {
    let (temp, root) = padded_hook("PreToolUse", 64 * 1024);
    let outcome = dispatch_deny(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "under-cap deny decision must apply"
    );
}

/// #3111 review G1.1: an over-cap `PreModelSwitch` hook never gave an
/// answer, so it must block the switch with the cap message, exactly like a
/// timeout does — the cap must not make the hook more permissive.
#[tokio::test]
async fn pre_model_switch_over_output_cap_blocks_the_switch() {
    let (temp, _root) = padded_hook("PreModelSwitch", 2 * 1024 * 1024);
    let error = pre_model_switch(
        &sources(temp.path()),
        &session("cap-block"),
        &switch("model-b"),
    )
    .await
    .expect_err("an over-cap PreModelSwitch hook must block the switch");
    assert!(
        error.contains("output cap"),
        "the block reason must be the cap message: {error}"
    );
    assert!(!error.contains("timed out"), "not a timeout path: {error}");
}

/// #3111 review G1.2: the hook goes over the cap and then stays alive for
/// three more seconds before writing a survivor marker. The runner must end
/// the run with the cap reason (never the 300-second timeout) and kill the
/// process tree, so the survivor marker must never appear. The deadline is
/// 100x the hook's lifetime, so no assertion depends on machine speed.
#[tokio::test]
async fn command_hook_over_output_cap_kills_a_hook_that_stays_alive() {
    let dir = tempfile::tempdir().unwrap();
    let survivor = dir.path().join("survivor");
    let survivor_str = survivor.to_string_lossy();
    let sh = format!(
        "yes a | tr -d '\\n' | head -c {}; sleep 3; : > '{}'",
        2 * 1024 * 1024,
        survivor_str
    );
    let ps = format!(
        "[Console]::Out.Write(('a' * {})); Start-Sleep -Seconds 3; Set-Content -Path '{}' -Value x",
        2 * 1024 * 1024,
        survivor_str
    );
    let hooks_json = json!({
        "hooks": { "PreModelSwitch": [{ "hooks": [{
            "type": "command", "command": sh, "powershell": ps, "timeout": 300,
        }] }] }
    })
    .to_string();
    let (temp, _root) = setup_approved_plugin(&hooks_json);

    let started = Instant::now();
    let error = pre_model_switch(
        &sources(temp.path()),
        &session("cap-kill"),
        &switch("model-b"),
    )
    .await
    .expect_err("an over-cap PreModelSwitch hook must block the switch");
    let elapsed = started.elapsed();
    assert!(
        error.contains("output cap") && !error.contains("timed out"),
        "the run must end with the cap reason, not a timeout: {error}"
    );
    assert!(
        elapsed < Duration::from_secs(30),
        "the run must end via the kill, not the 300-second deadline: {elapsed:?}"
    );

    // The hook would have written the marker at about 3 seconds; the kill
    // must have prevented that.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(
        !survivor.exists(),
        "the over-cap hook process must have been killed"
    );
}
