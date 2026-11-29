//! Handler selection and execution: matcher filtering, the stdio handler,
//! and the HTTP handler. Side effects (spawning, I/O) stay in this layer.

use super::command::{build_hook_command, HookEnv};
use super::http::run_http_hook;
use crate::services::hooks::context::append_hook_context;
use crate::services::hooks::output::{normalize, HookDecision, HookOutput};
use crate::services::hooks::schema::{HookEvent, HookHandler, DEFAULT_HOOK_TIMEOUT_MS};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::time::timeout;

/// #3111: hard cap on the bytes the command-hook runner keeps from stdout
/// and stderr, per stream. A hook that emits more is stopped, killed, and
/// its run skipped. 1 MiB is far above any real hook decision, which is
/// small JSON, so a legitimate hook never trips it.
pub(super) const MAX_HOOK_OUTPUT_BYTES: usize = 1024 * 1024;

pub(super) async fn run_matching_handler(
    session_id: &str,
    event: HookEvent,
    env: &HookEnv,
    handler: &HookHandler,
    envelope_json: &str,
) -> Option<HookOutput> {
    match run_hook_handler(event, env, handler, envelope_json).await {
        HookRunOutcome::Applied(output) => {
            if event == HookEvent::SessionStart {
                if let Some(ctx) = output
                    .additional_context
                    .as_ref()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    append_hook_context(session_id, ctx);
                }
            }
            Some(output)
        }
        // Claude Code blocks a model switch whose hook does not answer in
        // time. #3111 review G1.1: over-cap output is also "no answer" — a
        // PreModelSwitch hook must not become more permissive because of
        // the cap, so an over-limit run blocks the switch like a timeout.
        HookRunOutcome::TimedOut(reason) | HookRunOutcome::OverLimit(reason)
            if event == HookEvent::PreModelSwitch =>
        {
            log::warn!(
                "PreModelSwitch hook blocked the switch for session {}: {}",
                session_id,
                reason
            );
            Some(HookOutput {
                decision: Some(HookDecision::Block),
                reason: Some(reason),
                ..HookOutput::default()
            })
        }
        HookRunOutcome::Skipped(reason)
        | HookRunOutcome::TimedOut(reason)
        | HookRunOutcome::OverLimit(reason) => {
            log::debug!(
                "hook handler ({}) skipped for session {}: {}",
                event.as_str(),
                session_id,
                reason
            );
            None
        }
    }
}

pub(super) enum HookRunOutcome {
    Applied(HookOutput),
    Skipped(String),
    TimedOut(String),
    /// The hook emitted over the cap and was killed. Blocked like
    /// `TimedOut` for `PreModelSwitch`, skipped like `Skipped` otherwise.
    OverLimit(String),
}

/// Failure of a hook run. `OverLimit` means the hook emitted more than
/// `MAX_HOOK_OUTPUT_BYTES` on one stream, so its process tree is killed
/// instead of kept waiting (#3111).
#[derive(Debug)]
pub(super) enum RunFailure {
    OverLimit(String),
    Failed(String),
}

/// Read at most `MAX_HOOK_OUTPUT_BYTES` from a hook pipe. Once a chunk
/// would cross the cap the read stops early and names the stream; the
/// bytes already read are dropped, so kept memory never exceeds the cap.
pub(super) async fn read_capped<R>(mut pipe: R, stream: &str) -> Result<Vec<u8>, RunFailure>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    // Heap-allocated on purpose: a stack array here is embedded in this
    // future, and this future is awaited inline inside the session-manager
    // futures that the warp route tree polls on tokio worker threads
    // (2 MiB default stack). A 16 KiB inline array made those futures large
    // enough to overflow the worker stack on macOS CI (#3111).
    let mut chunk = vec![0u8; 16 * 1024];
    loop {
        let n = pipe
            .read(&mut chunk)
            .await
            .map_err(|e| RunFailure::Failed(format!("{stream} read failed: {e}")))?;
        if n == 0 {
            return Ok(buf);
        }
        if buf.len() + n > MAX_HOOK_OUTPUT_BYTES {
            return Err(RunFailure::OverLimit(format!(
                "{stream} exceeded the {MAX_HOOK_OUTPUT_BYTES}-byte output cap"
            )));
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Best-effort kill of a hook's process tree, used for both timeouts and
/// over-limit output (#3111).
async fn kill_hook_tree(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = tokio::task::spawn_blocking(move || {
            crate::utils::process::force_kill_process_tree(pid)
        })
        .await;
    }
}

async fn run_hook_handler(
    event: HookEvent,
    env: &HookEnv,
    handler: &HookHandler,
    envelope_json: &str,
) -> HookRunOutcome {
    let timeout_ms = if handler.timeout_ms == 0 {
        DEFAULT_HOOK_TIMEOUT_MS
    } else {
        handler.timeout_ms
    };
    let deadline = Duration::from_millis(timeout_ms);

    if let Some(http) = &handler.http {
        return run_http_hook(event, http, deadline, envelope_json).await;
    }

    let mut child = match build_hook_command(env, handler) {
        Ok(mut cmd) => match cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return HookRunOutcome::Skipped(format!("spawn failed: {e}"));
            }
        },
        Err(e) => return HookRunOutcome::Skipped(e),
    };

    let pid = child.id();
    let mut stdin = child.stdin.take();
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let envelope_bytes = envelope_json.as_bytes().to_vec();
    let run_future = async {
        let write_stdin = async {
            if let Some(mut pipe) = stdin.take() {
                if let Err(e) = pipe.write_all(&envelope_bytes).await {
                    if e.kind() != std::io::ErrorKind::BrokenPipe {
                        return Err(RunFailure::Failed(format!("stdin write failed: {e}")));
                    }
                }
            }
            Ok::<(), RunFailure>(())
        };
        let read_stdout = async {
            match stdout_pipe.take() {
                Some(pipe) => read_capped(pipe, "stdout").await,
                None => Ok(Vec::new()),
            }
        };
        let read_stderr = async {
            match stderr_pipe.take() {
                Some(pipe) => read_capped(pipe, "stderr").await,
                None => Ok(Vec::new()),
            }
        };

        // try_join!: the first failure (e.g. an over-cap stream) stops the
        // other reads immediately instead of draining them to the end.
        let (_, stdout, stderr) = tokio::try_join!(write_stdin, read_stdout, read_stderr)?;
        let status = child
            .wait()
            .await
            .map_err(|e| RunFailure::Failed(format!("wait failed: {e}")))?;
        Ok::<std::process::Output, RunFailure>(std::process::Output {
            status,
            stdout,
            stderr,
        })
    };

    let output = match timeout(deadline, run_future).await {
        Ok(Ok(out)) => out,
        Ok(Err(RunFailure::OverLimit(reason))) => {
            log::warn!("hook output over limit, killing the hook process: {reason}");
            kill_hook_tree(pid).await;
            return HookRunOutcome::OverLimit(reason);
        }
        Ok(Err(RunFailure::Failed(reason))) => return HookRunOutcome::Skipped(reason),
        Err(_) => {
            kill_hook_tree(pid).await;
            return HookRunOutcome::TimedOut("hook timed out".to_string());
        }
    };

    let status = output.status;
    let code = status.code().unwrap_or(-1);
    if code == 2 && event.exit_code_2_blocks() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return HookRunOutcome::Applied(HookOutput {
            decision: Some(HookDecision::Block),
            reason: (!stderr.is_empty()).then_some(stderr),
            ..HookOutput::default()
        });
    }
    if code == 2 {
        return HookRunOutcome::Skipped("hook exit 2 (fail-open)".to_string());
    }
    if !status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return HookRunOutcome::Skipped(format!("hook exit {code}: {}", stderr.trim()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed = normalize(&stdout, event);
    HookRunOutcome::Applied(parsed)
}
