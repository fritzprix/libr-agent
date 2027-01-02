use super::*;
use llm_client::{ChatProvider, CustomOpenAi, Endpoint};

/// A provider using every trait default, so `http_error` classifies with
/// the same rules the client uses (#3380).
fn default_test_provider() -> CustomOpenAi {
    CustomOpenAi {
        endpoint: Endpoint {
            base_url: "http://127.0.0.1:1".to_string(),
            api_key: None,
        },
    }
}

fn msg_with_content(content: Vec<MCPContent>) -> Message {
    Message {
        id: "m1".to_string(),
        session_id: "s1".to_string(),
        role: "user".to_string(),
        content,
        tool_calls: None,
        tool_call_id: None,
        is_streaming: None,
        thinking: None,
        thinking_signature: None,
        assistant_id: None,
        attachments: None,
        tool_use: None,
        usage: None,
        prompt_tokens: None,
        created_at: 0,
        updated_at: 0,
        source: None,
        error: None,
        metadata: None,
    }
}

fn image_msg() -> Message {
    msg_with_content(vec![
        MCPContent::Text {
            text: "describe".to_string(),
        },
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
    ])
}

fn video_part(uri: Option<&str>, data: Option<&str>) -> MCPContent {
    MCPContent::Video {
        data: data.map(str::to_string),
        uri: uri.map(str::to_string),
        mime_type: "video/mp4".to_string(),
    }
}

/// Fake plugin that echoes the `modality` and `path` fields of its stdin
/// request, so tests can assert what the runner actually passed.
#[cfg(unix)]
const ECHO_REQUEST_PLUGIN: &str = r#"#!/bin/sh
input=$(cat)
modality=$(printf '%s' "$input" | sed -n 's/.*"modality":"\([^"]*\)".*/\1/p')
path=$(printf '%s' "$input" | sed -n 's/.*"path":"\([^"]*\)".*/\1/p')
printf '{"ok":true,"text":"modality=%s path=%s"}\n' "$modality" "$path"
"#;

fn text_parts(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .flat_map(|m| m.content.iter())
        .filter_map(|part| match part {
            MCPContent::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Install a runnable fake plugin under `{base}/harness-plugins/media-assist/v1`
/// so `media_assist::load_status` reports it installed and `run_plugin`
/// actually spawns it.
fn install_fake_plugin(base: &Path, script: &str) {
    let dir = base.join(crate::media_assist::PLUGIN_RELATIVE_DIR);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::json!({
            "interfaceVersion": crate::media_assist::INTERFACE_VERSION,
            "name": "fake-assist",
            "timeoutMs": 5_000,
        })
        .to_string(),
    )
    .unwrap();
    let run_path = dir.join("run");
    std::fs::write(&run_path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn fallback_decision_matches_multimodal_rejects_and_ignores_others() {
    let msgs = vec![image_msg()];
    let text_only = vec![msg_with_content(vec![MCPContent::Text {
        text: "hi".to_string(),
    }])];

    // 400 with multimodal hint -> true
    assert!(should_attempt_media_assist_fallback(
        &LlmError::from_http_status(400, "model does not support image input"),
        &msgs
    ));
    // 415 -> always true when media present
    assert!(should_attempt_media_assist_fallback(
        &LlmError::from_http_status(415, "unsupported media type"),
        &msgs
    ));
    // 500 with explicit capability reject -> true
    assert!(should_attempt_media_assist_fallback(
        &LlmError::from_http_status(500, "audio input is not supported; missing mmproj"),
        &msgs
    ));
    // Opaque 500 -> false
    assert!(!should_attempt_media_assist_fallback(
        &LlmError::from_http_status(500, "internal server error while processing image"),
        &msgs
    ));
    // 429 rate limit -> false
    assert!(!should_attempt_media_assist_fallback(
        &LlmError::from_http_status(429, "rate limit exceeded for image"),
        &msgs
    ));
    // Context limit -> false, by the typed kind the default `http_error`
    // sets (#3380): this message mentions "image", which the old text
    // regex could not tell from a multimodal rejection.
    let overflow =
        default_test_provider().http_error(400, "maximum context length exceeded with image");
    assert_eq!(overflow.kind, ErrorKind::ContextOverflow);
    assert!(!should_attempt_media_assist_fallback(&overflow, &msgs));
    // No multimodal parts -> false
    assert!(!should_attempt_media_assist_fallback(
        &LlmError::from_http_status(400, "model does not support image input"),
        &text_only
    ));
}

#[tokio::test]
async fn route_memory_persists_for_same_route_and_clears_on_change() {
    // The route memory is process-wide; hold the global test lock so
    // tests that assert on it (#3858 completion.rs) do not race.
    let _lock = crate::state::lock_test_global_state().await;
    clear_strip_route_memory();
    assert!(!should_strip_for_route("openai", "gpt-4o-mini"));

    confirm_strip_mimes_for_route("openai", "gpt-4o-mini", &["image/png".to_string()]);
    assert!(should_strip_for_route("openai", "gpt-4o-mini"));
    // #3864: confirmations on the same route union per MIME type.
    confirm_strip_mimes_for_route("openai", "gpt-4o-mini", &["video/mp4".to_string()]);
    let confirmed = confirmed_strip_mimes_for_route("openai", "gpt-4o-mini");
    assert_eq!(confirmed.len(), 2);
    assert!(confirmed.contains("image/png") && confirmed.contains("video/mp4"));
    // A different model on the same provider is a different route.
    assert!(!should_strip_for_route("openai", "gpt-4o"));
    // Changing route cleared memory
    assert!(!should_strip_for_route("openai", "gpt-4o-mini"));
}

fn assistant_msg(text: &str) -> Message {
    let mut message = msg_with_content(vec![MCPContent::Text {
        text: text.to_string(),
    }]);
    message.role = "assistant".to_string();
    message
}

/// #3858: per-turn redaction needs BOTH a proven multimodal success
/// earlier in the thread and new media in the latest turn.
#[test]
fn selective_redaction_requires_prior_success_and_new_latest_media() {
    let prior_image = image_msg();
    let assistant = assistant_msg("done");
    let latest_image = msg_with_content(vec![
        MCPContent::Text {
            text: "describe again".to_string(),
        },
        MCPContent::Image {
            data: Some("BBBB".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
    ]);

    // Prior success + new media in the latest turn -> per-turn redaction.
    assert!(selective_redaction_applies(&[
        prior_image.clone(),
        assistant.clone(),
        latest_image.clone()
    ]));
    // No assistant reply yet -> nothing proved; stay route-wide (#3090).
    assert!(!selective_redaction_applies(&[latest_image.clone()]));
    // Prior success but the latest turn is text-only -> route-wide.
    assert!(!selective_redaction_applies(&[
        prior_image.clone(),
        assistant.clone()
    ]));
    // Media only after the assistant (no prior success) -> route-wide.
    assert!(!selective_redaction_applies(&[
        assistant_msg("hi"),
        latest_image.clone(),
    ]));
}

/// #3858: redaction preserves the KV-cache prefix (everything up to and
/// including the last assistant message) and replaces only the latest
/// turn's media with the per-turn placeholder.
#[test]
fn redact_latest_turn_keeps_earlier_media_and_marks_the_turn() {
    let messages = vec![
        image_msg(),
        assistant_msg("done"),
        msg_with_content(vec![
            MCPContent::Text {
                text: "describe again".to_string(),
            },
            MCPContent::Image {
                data: Some("BBBB".to_string()),
                uri: None,
                mime_type: "image/png".to_string(),
            },
        ]),
    ];
    let redacted = redact_latest_turn_media(&messages);
    assert_eq!(redacted.len(), 3);

    // Prefix untouched: the earlier image and the assistant reply survive.
    assert!(matches!(redacted[0].content[1], MCPContent::Image { .. }));
    assert_eq!(redacted[1].role, "assistant");

    // Latest turn: media redacted, text kept, per-turn placeholder added.
    assert!(!redacted[2].content.iter().any(is_multimodal_part));
    assert!(text_parts(&redacted[2..])
        .iter()
        .any(|t| t == "describe again"));
    assert!(text_parts(&redacted[2..])
        .iter()
        .any(|t| t.contains("latest turn")));
    // The route-wide placeholder wording is not used here.
    assert!(!text_parts(&redacted[2..])
        .iter()
        .any(|t| t.contains("this model/runtime rejected it")));
}

#[test]
fn strip_replaces_media_with_placeholder_and_keeps_text() {
    let stripped = strip_multimodal_from_messages(&[image_msg()]);
    assert_eq!(stripped.len(), 1);
    assert_eq!(stripped[0].content.len(), 2);
    match &stripped[0].content[1] {
        MCPContent::Text { text } => {
            assert!(text.contains("[media-assist] Multimodal image was stripped"));
            assert!(text.contains("@skill:libragent-plugin"));
        }
        other => panic!("expected placeholder text, got {other:?}"),
    }
}

#[tokio::test]
async fn docker_isolated_session_never_runs_plugin() {
    // An actually installed plugin: if the isolation check were removed,
    // the plugin would run and leave its marker file behind.
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("plugin-ran");
    install_fake_plugin(
            tmp.path(),
            &format!(
                "#!/bin/sh\ncat >/dev/null\ntouch '{}'\necho '{{\"ok\":true,\"text\":\"converted\"}}'\n",
                marker.display()
            ),
        );
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry_with_dir(&[image_msg()], Some(tmp.path()), true)
            .await;
    assert!(!used_plugin);
    assert!(
        !marker.exists(),
        "docker-isolated session ran the host plugin"
    );
    assert!(!messages_have_multimodal_parts(&prepared));
    assert!(text_parts(&prepared)
        .iter()
        .any(|t| t.contains("[media-assist]")));
}

#[cfg(unix)] // the fake plugin is a POSIX shell script
#[tokio::test]
async fn installed_plugin_converts_media_parts() {
    let tmp = tempfile::tempdir().unwrap();
    install_fake_plugin(
        tmp.path(),
        "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":true,\"text\":\"a cat on a mat\"}'\n",
    );
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry_with_dir(&[image_msg()], Some(tmp.path()), false)
            .await;
    assert!(used_plugin);
    assert!(!messages_have_multimodal_parts(&prepared));
    let text = text_parts(&prepared).join("\n");
    assert!(text.contains("[media-assist:image]"), "text: {text}");
    assert!(text.contains("a cat on a mat"), "text: {text}");
}

#[cfg(unix)] // the fake plugin is a POSIX shell script
#[tokio::test]
async fn failing_plugin_strips_media_with_placeholder() {
    let tmp = tempfile::tempdir().unwrap();
    install_fake_plugin(
            tmp.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":false,\"error\":\"exec_failed\",\"message\":\"no asr\"}'\n",
        );
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry_with_dir(&[image_msg()], Some(tmp.path()), false)
            .await;
    assert!(!used_plugin);
    assert!(!messages_have_multimodal_parts(&prepared));
    assert!(text_parts(&prepared)
        .iter()
        .any(|t| t.contains("@skill:libragent-plugin")));
}

#[tokio::test]
async fn missing_plugin_strips_media_with_placeholder() {
    let tmp = tempfile::tempdir().unwrap();
    let (prepared, used_plugin) =
        prepare_messages_for_media_assist_retry_with_dir(&[image_msg()], Some(tmp.path()), false)
            .await;
    assert!(!used_plugin);
    assert!(!messages_have_multimodal_parts(&prepared));
    assert!(text_parts(&prepared)
        .iter()
        .any(|t| t.contains("[media-assist]")));
}

#[test]
fn status_less_multimodal_rejection_still_triggers_fallback() {
    // Stream/transport errors carry no HTTP status; multimodal hint still applies.
    let msgs = vec![image_msg()];
    let stream_error = LlmError::new(
        ErrorKind::Service,
        "TEST",
        "stream failed: model does not support image input",
    );
    assert!(should_attempt_media_assist_fallback(&stream_error, &msgs));

    let unrelated = LlmError::new(ErrorKind::Network, "TEST", "connection reset by peer");
    assert!(!should_attempt_media_assist_fallback(&unrelated, &msgs));
}

#[test]
fn collect_stripped_modalities_detects_video() {
    // #3757 added video parts; #3758 strips them like image and audio.
    let stripped = collect_stripped_modalities(&[video_part(None, Some("AAAA"))]);
    assert!(stripped.video);
    assert!(!stripped.image);
    assert!(!stripped.audio);
    assert!(stripped.any());
}

#[test]
fn video_only_message_strips_with_video_placeholder() {
    // Before #3758 a video-only message survived the pre-strip untouched
    // because `collect_stripped_modalities` only knew image and audio.
    let msgs = vec![msg_with_content(vec![
        MCPContent::Text {
            text: "watch".to_string(),
        },
        video_part(None, Some("AAAA")),
    ])];
    let stripped = strip_multimodal_from_messages(&msgs);
    assert_eq!(stripped.len(), 1);
    assert!(!messages_have_multimodal_parts(&stripped));
    let texts = text_parts(&stripped);
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Multimodal video was stripped")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t.contains("@skill:libragent-plugin")));
}

#[test]
fn mixed_media_placeholder_names_all_stripped_kinds() {
    let msgs = vec![msg_with_content(vec![
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
        video_part(None, Some("AAAA")),
    ])];
    let stripped = strip_multimodal_from_messages(&msgs);
    assert!(
        text_parts(&stripped)
            .iter()
            .any(|t| t.contains("Multimodal image/video was stripped")),
        "{:?}",
        text_parts(&stripped)
    );
}

#[cfg(unix)] // the fake plugin is a POSIX shell script
#[tokio::test]
async fn video_part_reaches_plugin_with_modality_and_local_path() {
    let tmp = tempfile::tempdir().unwrap();
    let media = tmp.path().join("clip.mp4");
    std::fs::write(&media, b"fake video bytes").unwrap();
    install_fake_plugin(tmp.path(), ECHO_REQUEST_PLUGIN);
    // Inline data must not ride along when a local path exists: the
    // runner's inline input cap is 20 MiB and videos routinely exceed it.
    let part = video_part(
        Some(&format!("file://{}", media.display())),
        Some("aGVsbG8="),
    );
    let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
        &[msg_with_content(vec![part])],
        Some(tmp.path()),
        false,
    )
    .await;
    assert!(used_plugin);
    let text = text_parts(&prepared).join("\n");
    assert!(text.contains("[media-assist:video]"), "text: {text}");
    assert!(text.contains("modality=video"), "text: {text}");
    assert!(text.contains(&media.display().to_string()), "text: {text}");
    assert!(
        !text.contains("aGVsbG8="),
        "inline video data leaked to the plugin: {text}"
    );
}

#[cfg(unix)] // the fake plugin is a POSIX shell script
#[tokio::test]
async fn failing_plugin_strips_video_with_placeholder() {
    let tmp = tempfile::tempdir().unwrap();
    install_fake_plugin(
            tmp.path(),
            "#!/bin/sh\ncat >/dev/null\necho '{\"ok\":false,\"error\":\"exec_failed\",\"message\":\"no video support\"}'\n",
        );
    let (prepared, used_plugin) = prepare_messages_for_media_assist_retry_with_dir(
        &[msg_with_content(vec![video_part(None, Some("AAAA"))])],
        Some(tmp.path()),
        false,
    )
    .await;
    assert!(!used_plugin);
    assert!(!messages_have_multimodal_parts(&prepared));
    assert!(
        text_parts(&prepared)
            .iter()
            .any(|t| t.contains("Multimodal video was stripped")),
        "{:?}",
        text_parts(&prepared)
    );
}

#[cfg(unix)] // the fake plugin is a POSIX shell script
#[tokio::test]
async fn convert_video_parts_converts_video_and_keeps_image_audio() {
    let tmp = tempfile::tempdir().unwrap();
    install_fake_plugin(tmp.path(), ECHO_REQUEST_PLUGIN);
    let messages = vec![msg_with_content(vec![
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
        MCPContent::Audio {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "audio/wav".to_string(),
        },
        video_part(None, Some("AAAA")),
    ])];
    let converted = convert_video_parts_with_dir(&messages, tmp.path()).await;
    assert_eq!(converted.len(), 1);
    // The video became plugin text ...
    let text = text_parts(&converted).join("\n");
    assert!(text.contains("[media-assist:video]"), "text: {text}");
    // ... while image and audio parts stay untouched.
    assert!(converted[0]
        .content
        .iter()
        .any(|p| matches!(p, MCPContent::Image { .. })));
    assert!(converted[0]
        .content
        .iter()
        .any(|p| matches!(p, MCPContent::Audio { .. })));
    assert!(!converted[0]
        .content
        .iter()
        .any(|p| matches!(p, MCPContent::Video { .. })));
}

#[tokio::test]
async fn convert_video_parts_without_plugin_strips_video_only() {
    // No plugin installed: the video becomes the placeholder text while
    // image and audio parts stay untouched.
    let tmp = tempfile::tempdir().unwrap();
    let messages = vec![msg_with_content(vec![
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
        video_part(None, Some("AAAA")),
    ])];
    let converted = convert_video_parts_with_dir(&messages, tmp.path()).await;
    assert!(converted[0]
        .content
        .iter()
        .any(|p| matches!(p, MCPContent::Image { .. })));
    assert!(!converted[0]
        .content
        .iter()
        .any(|p| matches!(p, MCPContent::Video { .. })));
    assert!(
        text_parts(&converted)
            .iter()
            .any(|t| t.contains("Multimodal video was stripped")),
        "{:?}",
        text_parts(&converted)
    );
}

/// #3864: MIME normalization drops `;...` parameters, trims, lowercases,
/// and falls back to the modality default when the MIME is empty.
#[test]
fn part_mime_type_normalizes_and_defaults() {
    let image = MCPContent::Image {
        data: None,
        uri: None,
        mime_type: "  IMAGE/PNG; charset=utf-8 ".to_string(),
    };
    assert_eq!(part_mime_type(&image), "image/png");
    let empty_video = MCPContent::Video {
        data: None,
        uri: None,
        mime_type: String::new(),
    };
    assert_eq!(part_mime_type(&empty_video), "video/mp4");
    let text = MCPContent::Text {
        text: "hi".to_string(),
    };
    assert_eq!(part_mime_type(&text), "");
}

/// #3864 acceptance: a first turn with mixed `[video/mp4, image/png]` on a
/// route that handles images but not video — probes run last-added first;
/// the failed image probe confirms nothing, the successful video probe
/// confirms only `video/mp4`, and the image is delivered. The error string
/// ("Failed to load image or audio file") never selects the MIME type.
#[tokio::test]
async fn mixed_first_turn_probes_last_added_first_and_confirms_only_the_winner() {
    let _lock = crate::state::lock_test_global_state().await;
    clear_strip_route_memory();
    let messages = vec![msg_with_content(vec![
        video_part(None, Some("AAAA")),
        MCPContent::Image {
            data: Some("BBBB".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
    ])];
    let mut probe = MediaRejectionProbe::new(&messages);
    // Probe 1: image/png alone (last added). Stripping it keeps the video —
    // what the route actually rejects — so this attempt fails and confirms
    // nothing.
    let ProbeOutcome::Retry {
        messages: first_try,
        confirm_on_success,
    } = probe.next("s3864-mixed").await
    else {
        panic!("expected an image probe retry");
    };
    assert_eq!(confirm_on_success, vec!["image/png".to_string()]);
    assert!(
        first_try[0]
            .content
            .iter()
            .any(|part| matches!(part, MCPContent::Video { .. })),
        "the video must stay in the image probe"
    );
    // The image probe failed: probe video/mp4 alone next.
    let ProbeOutcome::Retry {
        messages: second_try,
        confirm_on_success,
    } = probe.next("s3864-mixed").await
    else {
        panic!("expected a video probe retry");
    };
    assert_eq!(confirm_on_success, vec!["video/mp4".to_string()]);
    assert!(
        second_try[0]
            .content
            .iter()
            .any(|part| matches!(part, MCPContent::Image { .. })),
        "the image must be delivered"
    );
    // Confirming the winner pre-strips video only: later image traffic on
    // the route passes through untouched (#3864 acceptance 1).
    confirm_strip_mimes_for_route("s3864-mixed", "mock-model", &confirm_on_success);
    let confirmed = confirmed_strip_mimes_for_route("s3864-mixed", "mock-model");
    assert_eq!(confirmed, ["video/mp4".to_string()].into_iter().collect());
    let (pre_stripped, _used) =
        prepare_messages_for_target_mimes_with_dir(&messages, None, false, &confirmed).await;
    assert!(
        pre_stripped[0]
            .content
            .iter()
            .any(|part| matches!(part, MCPContent::Image { .. })),
        "images must pass through a route with video-only memory"
    );
    assert!(
        !pre_stripped[0]
            .content
            .iter()
            .any(|part| matches!(part, MCPContent::Video { .. })),
        "the confirmed video must be pre-stripped"
    );
}

/// #3864 acceptance: a first turn with mixed `[video/mp4, image/png]` on a
/// route that handles neither — when both single-MIME probes fail, all
/// unproven candidates are stripped together and confirmed together.
#[tokio::test]
async fn mixed_first_turn_on_text_only_model_confirms_both_together() {
    let _lock = crate::state::lock_test_global_state().await;
    clear_strip_route_memory();
    let messages = vec![msg_with_content(vec![
        video_part(None, Some("AAAA")),
        MCPContent::Image {
            data: Some("BBBB".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
    ])];
    let mut probe = MediaRejectionProbe::new(&messages);
    // Probe 1: image/png alone — fails, the video still rejects.
    let ProbeOutcome::Retry {
        confirm_on_success, ..
    } = probe.next("s3864-combined").await
    else {
        panic!("expected the first probe");
    };
    assert_eq!(confirm_on_success, vec!["image/png".to_string()]);
    // Probe 2: video/mp4 alone — fails, the image still rejects.
    let ProbeOutcome::Retry {
        confirm_on_success, ..
    } = probe.next("s3864-combined").await
    else {
        panic!("expected the second probe");
    };
    assert_eq!(confirm_on_success, vec!["video/mp4".to_string()]);
    // No single-MIME success: strip all unproven candidates together.
    let ProbeOutcome::Retry {
        messages: combined,
        confirm_on_success,
    } = probe.next("s3864-combined").await
    else {
        panic!("expected a combined retry");
    };
    let mut sorted = confirm_on_success.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        vec!["image/png".to_string(), "video/mp4".to_string()]
    );
    assert!(!messages_have_multimodal_parts(&combined));
    // The combined attempt succeeding confirms both.
    confirm_strip_mimes_for_route("s3864-combined", "mock-model", &confirm_on_success);
    let confirmed = confirmed_strip_mimes_for_route("s3864-combined", "mock-model");
    assert_eq!(confirmed.len(), 2);
    assert!(matches!(
        probe.next("s3864-combined").await,
        ProbeOutcome::Done
    ));
}

/// #3864: a text-only latest turn with media earlier in the request probes
/// every MIME type in the request (last added first); a successful probe
/// confirms exactly that type, so the next text-only turn pre-strips it
/// without a second rejection while image traffic stays untouched.
#[tokio::test]
async fn text_only_latest_turn_probes_history_media_and_confirms_it() {
    let _lock = crate::state::lock_test_global_state().await;
    clear_strip_route_memory();
    let messages = vec![
        msg_with_content(vec![
            MCPContent::Text {
                text: "watch".to_string(),
            },
            video_part(None, Some("AAAA")),
        ]),
        assistant_msg("noted"),
        msg_with_content(vec![MCPContent::Text {
            text: "continue".to_string(),
        }]),
    ];
    let mut probe = MediaRejectionProbe::new(&messages);
    let ProbeOutcome::Retry {
        messages: first_try,
        confirm_on_success,
    } = probe.next("s3864-history").await
    else {
        panic!("expected a history-media probe");
    };
    assert_eq!(confirm_on_success, vec!["video/mp4".to_string()]);
    assert!(!messages_have_multimodal_parts(&first_try));
    // One candidate, already probed: the plan is exhausted.
    assert!(matches!(
        probe.next("s3864-history").await,
        ProbeOutcome::Done
    ));
    // Confirming video/mp4 keeps later image-only turns untouched.
    confirm_strip_mimes_for_route("s3864-history", "mock-model", &confirm_on_success);
    let confirmed = confirmed_strip_mimes_for_route("s3864-history", "mock-model");
    let image_turn = vec![msg_with_content(vec![
        MCPContent::Text {
            text: "look".to_string(),
        },
        MCPContent::Image {
            data: Some("AAAA".to_string()),
            uri: None,
            mime_type: "image/png".to_string(),
        },
    ])];
    let (stripped, _used) =
        prepare_messages_for_target_mimes_with_dir(&image_turn, None, false, &confirmed).await;
    assert_eq!(stripped.len(), 1);
    assert!(stripped[0]
        .content
        .iter()
        .any(|part| matches!(part, MCPContent::Image { .. })));
}

// ---------------------------------------------------------------------------
// FR-8 (#3890): transcript-bearing voice messages strip audio silently.
// ---------------------------------------------------------------------------

/// Text parts of a content slice (the message-level `text_parts` helper
/// takes `&[Message]`; these tests work on `Vec<MCPContent>`).
fn content_texts(parts: &[MCPContent]) -> Vec<String> {
    parts
        .iter()
        .filter_map(|part| match part {
            MCPContent::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn voice_transcript_text(text: &str) -> MCPContent {
    MCPContent::Text {
        text: format!("[voice input]: {text}"),
    }
}

fn audio_part() -> MCPContent {
    MCPContent::Audio {
        data: Some("AAAA".to_string()),
        uri: None,
        mime_type: "audio/wav".to_string(),
    }
}

fn image_part() -> MCPContent {
    MCPContent::Image {
        data: Some("BBBB".to_string()),
        uri: None,
        mime_type: "image/png".to_string(),
    }
}

#[test]
fn transcript_bearing_audio_strips_without_placeholder() {
    // ASR transcript present: the audio is dropped and NO plugin placeholder
    // is appended — the transcript text already carries the content.
    let content = vec![voice_transcript_text("팀 싱크 잡아줘"), audio_part()];
    let stripped = strip_multimodal_content(&content);
    assert!(!stripped.iter().any(is_multimodal_part));
    assert_eq!(stripped.len(), 1, "{:?}", content_texts(&stripped));
    assert_eq!(
        content_texts(&stripped),
        vec!["[voice input]: 팀 싱크 잡아줘".to_string()]
    );
}

#[test]
fn transcript_bearing_audio_keeps_placeholder_for_other_media() {
    // Image + transcript-bearing audio: audio drops out of the placeholder,
    // the image still gets the guidance.
    let content = vec![voice_transcript_text("hello"), image_part(), audio_part()];
    let stripped = strip_multimodal_content(&content);
    let text = content_texts(&stripped).join("\n");
    assert!(text.contains("[media-assist]"), "text: {text}");
    assert!(
        text.contains("Multimodal image was stripped"),
        "text: {text}"
    );
    // Audio is dropped from the placeholder's kind list (the guidance
    // boilerplate still mentions "audio|image|video", so check the
    // placeholder phrase itself, not the bare word).
    assert!(!text.contains("Multimodal audio"), "text: {text}");
}

#[test]
fn raw_audio_without_transcript_keeps_placeholder() {
    // No transcript (`[voice input]` alone is the raw-audio case): the
    // existing plugin guidance stays.
    let content = vec![
        MCPContent::Text {
            text: "[voice input]".to_string(),
        },
        audio_part(),
    ];
    let stripped = strip_multimodal_content(&content);
    let text = content_texts(&stripped).join("\n");
    assert!(text.contains("[media-assist]"), "text: {text}");
    assert!(
        text.contains("Multimodal audio was stripped"),
        "text: {text}"
    );
}

#[test]
fn transcript_without_audio_is_untouched() {
    // Text-only voice message: nothing to strip, content passes through.
    let content = vec![voice_transcript_text("hello")];
    let stripped = strip_multimodal_content(&content);
    assert_eq!(stripped.len(), 1);
    assert!(matches!(&stripped[0], MCPContent::Text { .. }));
}

#[tokio::test]
async fn filtered_strip_honours_transcript_silence() {
    let _lock = crate::state::lock_test_global_state().await;
    clear_strip_route_memory();
    let confirmed = HashSet::from(["audio/wav".to_string()]);

    // Transcript-bearing: audio/wav stripped silently via the route-memory
    // pre-strip path.
    let messages = vec![msg_with_content(vec![
        voice_transcript_text("네"),
        audio_part(),
    ])];
    let (stripped, used) =
        prepare_messages_for_target_mimes_with_dir(&messages, None, false, &confirmed).await;
    assert!(!used);
    assert!(!messages_have_multimodal_parts(&stripped));
    assert!(!text_parts(&stripped).join("\n").contains("[media-assist]"));

    // Raw audio only: placeholder guidance stays.
    let messages = vec![msg_with_content(vec![audio_part()])];
    let (stripped, _used) =
        prepare_messages_for_target_mimes_with_dir(&messages, None, false, &confirmed).await;
    assert!(text_parts(&stripped).join("\n").contains("[media-assist]"));
}
