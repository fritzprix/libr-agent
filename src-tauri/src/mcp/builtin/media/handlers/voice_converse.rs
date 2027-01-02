//! `voiceConverse` tool handler (#3890): one local voice turn — optional
//! agent speech via OS TTS, microphone recording with energy EPD, on-device
//! ASR, and the `you:/user:/status:` result.
//!
//! Routing mirrors `captureScreen` (#3772): host audio is only reachable from
//! host sessions in GUI builds. Docker sessions (their stdio servers run in
//! the container, which has no host microphone) and headless builds are
//! rejected with guidance instead of silently failing.

use serde_json::Value;

use crate::mcp::builtin::error_guidance::{guided_error, ErrorCategory, ToolGroup};
use crate::mcp::session_isolation::exec_target::StdioExecTarget;
use crate::mcp::types::MCPResult;

fn headless_message() -> String {
    "Voice conversation requires the LibrAgent GUI app: this process is headless and has no access to host audio devices. Use media__listenContent on an audio file instead.".to_string()
}

fn docker_message() -> String {
    "Voice conversation is not available in Docker sessions: the tool runs inside the session container, which has no host microphone or speakers. Run media__voiceConverse from a host session in the GUI app.".to_string()
}

/// Parse + clamp the tool args (pure, unit-tested):
/// `speech` (optional, empty/blank → record first), `listen_timeout`
/// (1..=120, default 15), `epd` (default true).
pub(super) fn parse_args(args: &Value) -> (Option<String>, u32, bool) {
    let speech = args
        .get("speech")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let listen_timeout = args
        .get("listen_timeout")
        .and_then(Value::as_i64)
        .unwrap_or(15)
        .clamp(1, 120) as u32;
    let epd = args.get("epd").and_then(Value::as_bool).unwrap_or(true);
    (speech, listen_timeout, epd)
}

/// Where `voiceConverse` runs for one call (#3890), mirroring
/// [`super::capture_screen::select_capture_route`].
#[derive(Debug)]
pub(super) enum VoiceRoute {
    /// Host microphone/speakers in a GUI build.
    Host,
    /// Rejected with a guided error; never falls back across machines.
    Rejected((ErrorCategory, String)),
}

/// Pure routing decision for tests: given a resolved exec target and whether
/// this build has host audio support, where does the call go?
pub(super) fn select_voice_route(target: &StdioExecTarget, gui_available: bool) -> VoiceRoute {
    match target {
        StdioExecTarget::Host => {
            if gui_available {
                VoiceRoute::Host
            } else {
                VoiceRoute::Rejected((ErrorCategory::InvalidState, headless_message()))
            }
        }
        StdioExecTarget::Container(_) => {
            VoiceRoute::Rejected((ErrorCategory::InvalidState, docker_message()))
        }
    }
}

/// Handle the `voiceConverse` tool: route by the calling session (#3890).
pub async fn handle_voice_converse(args: Value, session_id: String) -> Result<MCPResult, String> {
    let route = match StdioExecTarget::for_session(Some(&session_id)).await {
        Ok(target) => select_voice_route(&target, cfg!(feature = "gui")),
        Err(e) => VoiceRoute::Rejected((ErrorCategory::InvalidState, e)),
    };
    match route {
        VoiceRoute::Host => host_voice_turn(args, session_id).await,
        VoiceRoute::Rejected((category, message)) => {
            Ok(guided_error(category, message, ToolGroup::Media).to_mcp_result())
        }
    }
}

/// GUI build: the full turn. Headless builds never reach host audio.
#[cfg(feature = "gui")]
async fn host_voice_turn(args: Value, session_id: String) -> Result<MCPResult, String> {
    let (speech, listen_timeout, epd) = parse_args(&args);

    // Settings (ASR language resolution, microphone, TTS voice).
    let (lang, mic_device_id, tts_voice_id) = crate::commands::voice::converse_settings().await?;

    // Guided busy error before touching devices; `session::begin` stays the
    // real fence against races.
    if crate::voice::session::is_busy() {
        return Ok(guided_error(
            ErrorCategory::InvalidState,
            "A voice recording is already in progress. Finish or cancel it first (voice_finish_listening / voice_cancel).",
            ToolGroup::Media,
        )
        .to_mcp_result());
    }

    // Guided pack-missing error (FR-3): no microphone work happens without a
    // model on disk.
    let base = crate::session::get_session_manager()?
        .get_base_data_dir()
        .clone();
    if crate::voice::model_manager::installed_model_paths(&base, &lang).is_none() {
        return Ok(guided_error(
            ErrorCategory::ResourceNotFound,
            crate::voice::session::missing_pack_message(&lang),
            ToolGroup::Media,
        )
        .to_mcp_result());
    }

    let params = crate::commands::voice::converse_params(
        session_id,
        speech,
        listen_timeout,
        epd,
        lang,
        mic_device_id,
        tts_voice_id,
    );
    let result = tokio::task::spawn_blocking(move || crate::voice::session::run_converse(params))
        .await
        .map_err(|e| format!("voice task failed: {e}"))??;
    Ok(MCPResult::success(&result))
}

/// Headless build: voice needs host audio devices, which this process lacks.
#[cfg(not(feature = "gui"))]
async fn host_voice_turn(_args: Value, _session_id: String) -> Result<MCPResult, String> {
    Ok(guided_error(
        ErrorCategory::InvalidState,
        headless_message(),
        ToolGroup::Media,
    )
    .to_mcp_result())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::session_isolation::exec_target::test_docker_session;
    use crate::models::workspace_isolation::DockerWorkspaceConfig;
    use serde_json::json;

    #[test]
    fn args_defaults_and_clamping() {
        let (speech, timeout, epd) = parse_args(&json!({}));
        assert_eq!(speech, None);
        assert_eq!(timeout, 15);
        assert!(epd);

        let (speech, timeout, epd) = parse_args(&json!({
            "speech": "  hello  ",
            "listen_timeout": 999,
            "epd": false
        }));
        assert_eq!(speech.as_deref(), Some("hello"));
        assert_eq!(timeout, 120);
        assert!(!epd);

        let (speech, timeout, _) = parse_args(&json!({"speech": "   ", "listen_timeout": 0}));
        assert_eq!(speech, None);
        assert_eq!(timeout, 1);
    }

    #[test]
    fn routing_matches_capture_screen_rules() {
        assert!(matches!(
            select_voice_route(&StdioExecTarget::Host, true),
            VoiceRoute::Host
        ));
        match select_voice_route(&StdioExecTarget::Host, false) {
            VoiceRoute::Rejected((category, msg)) => {
                assert_eq!(category, ErrorCategory::InvalidState);
                assert!(msg.contains("headless"), "{msg}");
            }
            other => panic!("expected rejection, got {other:?}"),
        }
        // Docker sessions are rejected in both builds (no host microphone).
        for gui in [true, false] {
            let docker = test_docker_session(DockerWorkspaceConfig::default());
            match select_voice_route(&StdioExecTarget::Container(Box::new(docker)), gui) {
                VoiceRoute::Rejected((category, msg)) => {
                    assert_eq!(category, ErrorCategory::InvalidState);
                    assert!(msg.contains("Docker"), "{msg}");
                }
                other => panic!("expected rejection, got {other:?}"),
            }
        }
    }

    #[test]
    fn guided_messages_name_the_alternative() {
        assert!(headless_message().contains("listenContent"));
        assert!(docker_message().contains("host session"));
    }
}
