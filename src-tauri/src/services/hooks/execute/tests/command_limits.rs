//! #3111: the command-hook runner caps stdout and stderr, so a faulty or
//! untrusted hook cannot make the app hold unbounded bytes in memory.

use super::super::handler::{read_capped, RunFailure, MAX_HOOK_OUTPUT_BYTES};
use super::*;
use serde_json::json;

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

/// One `PreToolUse` command hook whose stdout is a deny decision padded to
/// roughly `pad_bytes` of `a`. The padding is a valid JSON string body, so
/// without the cap the full output would parse and the deny would apply —
/// a skipped outcome can only come from the cap.
fn padded_deny_hook(pad_bytes: usize) -> (TempDir, PathBuf) {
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
            "PreToolUse": [{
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
    let (temp, root) = padded_deny_hook(2 * 1024 * 1024);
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
    let (temp, root) = padded_deny_hook(64 * 1024);
    let outcome = dispatch_deny(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "under-cap deny decision must apply"
    );
}
