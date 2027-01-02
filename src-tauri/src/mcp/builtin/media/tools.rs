use crate::mcp::schema::JSONSchema;
use crate::mcp::utils::schema_builder::*;
use crate::mcp::MCPTool;

/// Returns all tools provided by the Media server.
pub fn all_tools() -> Vec<MCPTool> {
    vec![
        see_tool(),
        listen_tool(),
        capture_screen_tool(),
        voice_converse_tool(),
        assist_plugin_status_tool(),
        deploy_assist_plugin_tool(),
    ]
}

fn see_tool() -> MCPTool {
    MCPTool {
        name: "seeContent".to_string(),
        title: Some("See Content".to_string()),
        description: r#"Fetch an image and include it in the conversation so you can visually analyse it.

**When to use:** on-screen or visual content — screenshots, photos, diagrams, scanned pages, sparse video keyframes for text/UI that is visible in the image.

**When not to use:** speech, dialogue, soundtrack, or other audio understanding — use `listenContent` on an audio file (extract audio from video first if needed). Do not invent frame-OCR or custom ASR/OCR pipelines as a substitute for `listenContent` when audio is available or extractable.

**Supported formats:** JPEG, PNG, GIF, WebP, BMP, SVG

**Best Practices:**
- Images consume substantial multimodal tokens — avoid calling `seeContent` on every frame of a long video or every file in a large set.
- When many frames/files must be scanned and scripting tools are already available, filter or sample first, then call `seeContent` only on key frames or final verification samples.
- Do not spend the session installing OCR/ASR stacks when `seeContent` / `listenContent` can answer.

**Notes:**
- Maximum file size: 20 MB.
- Local paths must be inside the session workspace (relative, or Docker workdir absolute e.g. `/app/image.png`)."#.to_string(),
        input_schema: object_prop(
            vec![(
                "url".to_string(),
                string_prop_required(
                    "URL or local image path (https://…, workspace-relative, or Docker workdir absolute like /app/photo.jpg).",
                ),
            )],
            vec!["url".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn listen_tool() -> MCPTool {
    MCPTool {
        name: "listenContent".to_string(),
        title: Some("Listen Content".to_string()),
        description: r#"Fetch an audio file and include it in the conversation so you can analyse the audio.

**When to use:** speech, dialogue, soundtrack, transcription, or any audio understanding from a supported audio file. Prefer this over inventing offline ASR/OCR scripts when the goal is hearing what was said.

**When not to use:**
- Video containers (MP4/MKV/MOV) — extract an audio track to a supported format first, then call this tool on that file.
- On-screen / visual text in images — use `seeContent` instead.

**Supported formats:** MP3, WAV, OGG, AAC, FLAC, WEBM, M4A

**Notes:**
- Audio only — not video containers. Maximum file size: 20 MB.
- Local paths must be inside the session workspace (relative, or Docker workdir absolute e.g. `/app/clip.mp3`)."#
            .to_string(),
        input_schema: object_prop(
            vec![(
                "url".to_string(),
                string_prop_required(
                    "URL or local audio path (https://…, workspace-relative, or Docker workdir absolute like /app/clip.mp3).",
                ),
            )],
            vec!["url".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn capture_screen_tool() -> MCPTool {
    MCPTool {
        name: "captureScreen".to_string(),
        title: Some("Capture Screen".to_string()),
        description: r#"Capture the live desktop screen or a specific screen region and include the screenshot in the conversation as an image for visual analysis.

**Parameters:**
- `display_index` (optional integer, default: 0): Zero-based index of the display monitor to capture.
- `x` (optional integer): X coordinate of the top-left corner for area capture.
- `y` (optional integer): Y coordinate of the top-left corner for area capture.
- `width` (optional integer): Width in pixels of the area to capture (minimum: 1).
- `height` (optional integer): Height in pixels of the area to capture (minimum: 1).

**Notes & Caveats:**
- To capture a specific sub-region, ALL four parameters (`x`, `y`, `width`, `height`) must be provided. Partial region arguments will be rejected as an error.
- Region `x`/`y` are image-local to the selected monitor capture (0,0 = top-left of that monitor), not virtual-desktop absolute coordinates.
- If region parameters are omitted, the full display at `display_index` will be captured.
- Maximum payload size is 20 MB.
- Operating system permissions: Requires screen-recording permission if restricted by the OS (e.g., macOS or Wayland).
- Docker sessions: captures the session container's own virtual display (`scrot`, `:99`, 1280x800) when the session was created with `virtualDisplay: true`; `display_index` must be 0. Sessions without a virtual display are rejected — the host display is never captured from a Docker session.
- After capture, click with `desktop__computerControl` using the same `display_index` and raw image-pixel `x`/`y` (do not divide by DPI/`scale_factor`). Pass `width_scale`/`height_scale` from the capture response when listed (omitted scales default to 1.0). Conversion to absolute input coordinates is performed by the desktop tool."#
            .to_string(),
        input_schema: object_prop(
            vec![
                (
                    "display_index".to_string(),
                    integer_prop_with_default(
                        Some(0),
                        None,
                        0,
                        Some("Zero-based display monitor index (default: 0)."),
                    ),
                ),
                (
                    "x".to_string(),
                    integer_prop(
                        None,
                        None,
                        Some("X coordinate of the top-left corner for area capture (requires y, width, and height)."),
                    ),
                ),
                (
                    "y".to_string(),
                    integer_prop(
                        None,
                        None,
                        Some("Y coordinate of the top-left corner for area capture (requires x, width, and height)."),
                    ),
                ),
                (
                    "width".to_string(),
                    integer_prop(
                        Some(1),
                        None,
                        Some("Width in pixels of the area to capture (minimum: 1, requires x, y, and height)."),
                    ),
                ),
                (
                    "height".to_string(),
                    integer_prop(
                        Some(1),
                        None,
                        Some("Height in pixels of the area to capture (minimum: 1, requires x, y, and width)."),
                    ),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn voice_converse_tool() -> MCPTool {
    // `speech` is string|null: oneOf keeps both shapes valid for clients that
    // pass an explicit null (property-level oneOf has precedent in tool/tools.rs).
    let speech_prop = JSONSchema {
        description: Some(
            "Text for the app to speak aloud before listening (OS text-to-speech). Omit or pass null to start listening right away."
                .to_string(),
        ),
        one_of: Some(vec![
            string_prop(
                None,
                None,
                Some("Agent speech to play before recording the user."),
            ),
            JSONSchema::null(),
        ]),
        ..Default::default()
    };
    MCPTool {
        name: "voiceConverse".to_string(),
        title: Some("Voice Conversation".to_string()),
        description: r#"Have one local voice conversation turn: optionally speak `speech` aloud via the OS voice, listen to the user through the microphone, transcribe the reply on-device (no audio leaves the machine), and return the transcript.

**When to use:** the user wants to talk instead of type, or a user message starts with the `[voice input]:` marker — the user spoke by voice, so you can continue the voice conversation by calling this tool.

**Parameters:**
- `speech` (optional string|null): what the agent says before listening. Omit to listen first.
- `listen_timeout` (optional integer 1..120, default 15): maximum seconds to wait for the user to finish speaking.
- `epd` (optional boolean, default true): end the recording automatically after ~1.5 s of silence following speech.

**Result:** `you: <speech>` / `user: <transcript>` / `status: ok | timeout | cancelled`.

**Notes:**
- The speech recognition language pack for the app language must be installed (Settings > Voice); otherwise the tool returns a guided error.
- Only one voice recording can run at a time; the chat card offers Done speaking / Cancel buttons (`voice_finish_listening` / `voice_cancel`).
- Not available in Docker sessions or headless builds (no host microphone)."#
            .to_string(),
        input_schema: object_prop(
            vec![
                ("speech".to_string(), speech_prop),
                (
                    "listen_timeout".to_string(),
                    integer_prop_with_default(
                        Some(1),
                        Some(120),
                        15,
                        Some("Maximum seconds to wait for the user to finish speaking (1..120, default 15)."),
                    ),
                ),
                (
                    "epd".to_string(),
                    boolean_prop_with_default(
                        true,
                        Some("Stop recording automatically after ~1.5 s of silence following speech (default true)."),
                    ),
                ),
            ],
            vec![],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn assist_plugin_status_tool() -> MCPTool {
    MCPTool {
        name: "assistPluginStatus".to_string(),
        title: Some("Media Assist Plugin Status".to_string()),
        description: r#"Check whether a host MediaAssist plugin is installed under app local storage.

Used after multimodal LLM rejection (HTTP 400). When installed, LibrAgent can convert audio/image/video to text automatically. When missing, load @skill:libragent-plugin to implement, verify, and deploy."#
            .to_string(),
        input_schema: object_prop(vec![], vec![], None),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}

fn deploy_assist_plugin_tool() -> MCPTool {
    MCPTool {
        name: "deployAssistPlugin".to_string(),
        title: Some("Deploy Media Assist Plugin".to_string()),
        description: r#"Deploy a verified MediaAssist plugin into host app local storage (`harness-plugins/media-assist/v1`).

Writes only relative files: `manifest.json`, `run` (or `run.exe`/`run.cmd`/`run.bat` on Windows), optional `run.py` helper, `README.md` / `fixtures/<file>`. Runs on the host under Host isolation. Prefer @skill:libragent-plugin for implement → verify → deploy.

Requires hard user approval (sensitive tool; not bypassed by YOLO): installs an executable that LibrAgent may later spawn on multimodal 400 recovery. Blocked under Docker/Harbor session isolation — in those sessions convert media inside the container with CLI tools (ffmpeg/OCR) instead of deploying a host plugin.

`files` items: `{ "path": "manifest.json"|"run"|..., "content": "...", "base64"?: false }`."#
            .to_string(),
        input_schema: object_prop(
            vec![(
                "files".to_string(),
                array_schema(
                    object_prop(
                        vec![
                            (
                                "path".to_string(),
                                string_prop_required(
                                    "Relative path: manifest.json, run, run.exe/run.cmd/run.bat (Windows), run.py, README.md, or fixtures/<file>",
                                ),
                            ),
                            (
                                "content".to_string(),
                                string_prop_required(
                                    "File text, or base64 when base64=true",
                                ),
                            ),
                            (
                                "base64".to_string(),
                                boolean_prop(Some(
                                    "When true, content is base64-encoded bytes (default false).",
                                )),
                            ),
                        ],
                        vec!["path".to_string(), "content".to_string()],
                        None,
                    ),
                    Some("Plugin files to install on the host."),
                ),
            )],
            vec!["files".to_string()],
            None,
        ),
        output_schema: None,
        annotations: None,
        libragent_wait: None,
    }
}
