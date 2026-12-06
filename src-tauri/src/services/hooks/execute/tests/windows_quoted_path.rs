//! #3288: on Windows a command hook runs through `cmd.exe /C`. A hook whose
//! expanded command carries quotes — a quoted path under a directory with
//! spaces, after `${CLAUDE_PLUGIN_ROOT}` expansion — must run and apply, not
//! be skipped. On the pre-#3288 code `Command::args` escaped the quotes as
//! `\"`, which cmd does not treat as a close-quote, so the script never ran.

use super::*;
use serde_json::json;

/// A deny decision the hook script prints on stdout when it runs.
/// `normalize` turns it into `HookDecision::Block`, so an applied decision
/// proves the hook ran and was not skipped.
const DENY_JSON: &str = r#"{"hookSpecificOutput":{"permissionDecision":"deny","permissionDecisionReason":"quoted-path-hook-ran"}}"#;

/// An approved plugin whose one command hook runs `command` through the
/// platform shell. The script at `script_rel` (relative to the plugin root)
/// exists before the approval hashes are (re)computed: the approval hash
/// value covers the script files a command references
/// (`registry::approval`), which mirrors a real install, where the plugin
/// files are on disk when the user approves the hooks.
fn quoted_path_plugin(command: &str, script_rel: &str) -> (TempDir, PathBuf) {
    let hooks_json = json!({
        "hooks": {
            "PreToolUse": [{
                "hooks": [{ "type": "command", "command": command }]
            }]
        }
    })
    .to_string();
    let (temp, root) = setup_approved_plugin(&hooks_json);
    // `@echo off` keeps cmd from echoing the command line into stdout.
    let script = root.join(script_rel);
    fs::create_dir_all(script.parent().expect("script has a parent")).unwrap();
    fs::write(&script, format!("@echo off\r\necho {DENY_JSON}\r\n")).unwrap();
    reapprove_source(temp.path(), &root, &hooks_json);
    (temp, root)
}

async fn dispatch_pre_tool_use(temp: &Path, root: &Path) -> HookDispatchResult {
    let sid = format!("hook-quoted-path-{}", uuid::Uuid::new_v4());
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

/// #3288: a quoted path under a directory with spaces, after
/// `${CLAUDE_PLUGIN_ROOT}` expansion, runs and applies — not skipped.
#[tokio::test]
async fn windows_quoted_path_hook_runs_and_applies() {
    let command = "\"${CLAUDE_PLUGIN_ROOT}\\my dir\\hook.cmd\"".to_string();
    let (temp, root) = quoted_path_plugin(&command, "my dir/hook.cmd");
    let outcome = dispatch_pre_tool_use(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "the quoted-path hook must run and apply, not be skipped"
    );
}

/// #3288 control: an unquoted path with spaces — what `${CLAUDE_PLUGIN_ROOT}`
/// expansion produces when the plugin root itself has spaces — ran before the
/// fix and must keep running.
#[tokio::test]
async fn windows_unquoted_path_with_spaces_hook_runs() {
    let command = "${CLAUDE_PLUGIN_ROOT}\\my dir\\hook.cmd".to_string();
    let (temp, root) = quoted_path_plugin(&command, "my dir/hook.cmd");
    let outcome = dispatch_pre_tool_use(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "the unquoted spaced path must keep running after the fix"
    );
}

/// #3288: a quoted path without spaces was broken too — the `\"` escaping
/// broke it regardless of spaces.
#[tokio::test]
async fn windows_quoted_path_without_spaces_hook_runs() {
    let command = "\"${CLAUDE_PLUGIN_ROOT}\\hook.cmd\"".to_string();
    let (temp, root) = quoted_path_plugin(&command, "hook.cmd");
    let outcome = dispatch_pre_tool_use(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "the quoted path must run even without spaces"
    );
}

/// #3288: a quoted path followed by arguments keeps both the quotes and the
/// arguments.
#[tokio::test]
async fn windows_quoted_path_with_argument_hook_runs() {
    let command = "\"${CLAUDE_PLUGIN_ROOT}\\my dir\\hook.cmd\" --flag".to_string();
    let (temp, root) = quoted_path_plugin(&command, "my dir/hook.cmd");
    let outcome = dispatch_pre_tool_use(temp.path(), &root).await;
    assert_eq!(
        outcome.decision,
        Some(HookDecision::Block),
        "the quoted path with an argument must run and apply"
    );
}
