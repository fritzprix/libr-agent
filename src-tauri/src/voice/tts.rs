//! OS-native text-to-speech for voice conversation (#3890 FR-1, v1 scope).
//!
//! v1 speaks through the operating system's own speech engine — no cloud keys,
//! no bundled neural TTS (that is Phase 2, `neuphonic/neutts-mini-1`):
//! - macOS: `say`
//! - Windows: PowerShell `System.Speech.Synthesis.SpeechSynthesizer`
//! - Linux: `spd-say` (speech-dispatcher), falling back to `espeak-ng`
//!
//! [`speak`] blocks until playback finishes so callers can run TTS → record
//! sequentially (no howling). [`speak_cancellable`] additionally watches a
//! cancel flag and kills the speech process when set.

use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::voice::audio::VoiceDeviceInfo;

/// Outcome of [`speak_cancellable`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeakOutcome {
    /// Speech finished normally.
    Done,
    /// The cancel flag was set; the speech process was killed.
    Cancelled,
}

/// List OS TTS voices. Empty on engines without enumeration (Linux).
pub fn list_voices() -> Vec<VoiceDeviceInfo> {
    #[cfg(target_os = "macos")]
    {
        list_voices_macos()
    }
    #[cfg(target_os = "windows")]
    {
        list_voices_windows()
    }
    #[cfg(target_os = "linux")]
    {
        Vec::new()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
fn list_voices_macos() -> Vec<VoiceDeviceInfo> {
    // `say -v ?` prints lines like:  Samantha en_US # Hello, this is my voice.
    let Ok(output) = Command::new("say").arg("-v").arg("?").output() else {
        return Vec::new();
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut voices = Vec::new();
    for line in stdout.lines() {
        // Voice name is everything before the trailing "<lang> # comment" fields.
        let Some(hash) = line.find(" # ") else {
            continue;
        };
        let head = line[..hash].trim();
        let mut parts = head.rsplitn(2, ' ');
        let Some(lang) = parts.next() else { continue };
        let Some(name) = parts.next() else { continue };
        if lang.is_empty() || !lang.contains(['-', '_']) || name.is_empty() {
            continue;
        }
        voices.push(VoiceDeviceInfo {
            id: name.to_string(),
            name: format!("{name} ({lang})"),
            is_default: false,
        });
    }
    voices
}

#[cfg(target_os = "windows")]
fn list_voices_windows() -> Vec<VoiceDeviceInfo> {
    let script = "Add-Type -AssemblyName System.Speech; \
        (New-Object System.Speech.Synthesis.SpeechSynthesizer).GetVoices() | \
        ForEach-Object { $_.Id + '|' + $_.DisplayName + '|' + $_.Culture.Name }";
    let Some(stdout) = run_powershell(script) else {
        return Vec::new();
    };
    stdout
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('|');
            let id = fields.next()?.trim();
            let display = fields.next().unwrap_or("").trim();
            let culture = fields.next().unwrap_or("").trim();
            if id.is_empty() {
                return None;
            }
            Some(VoiceDeviceInfo {
                name: if culture.is_empty() {
                    display.to_string()
                } else {
                    format!("{display} ({culture})")
                },
                id: id.to_string(),
                is_default: false,
            })
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn run_powershell(script: &str) -> Option<String> {
    let output = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// PowerShell single-quote escaping (double the quote).
#[cfg(target_os = "windows")]
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// Build the platform speak command. Pure and unit-tested.
#[cfg(target_os = "macos")]
fn mac_say_command(text: &str, voice_id: Option<&str>) -> Command {
    let mut cmd = Command::new("say");
    if let Some(voice) = voice_id.map(str::trim).filter(|v| !v.is_empty()) {
        cmd.arg("-v").arg(voice);
    }
    cmd.arg(text);
    cmd
}

#[cfg(target_os = "windows")]
fn windows_speak_command(text: &str, voice_id: Option<&str>) -> String {
    let mut script = String::from(
        "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; ",
    );
    if let Some(voice) = voice_id.map(str::trim).filter(|v| !v.is_empty()) {
        script.push_str(&format!(
            "try {{ $s.SelectVoice({}) }} catch {{ }}; ",
            ps_quote(voice)
        ));
    }
    script.push_str(&format!("$s.Speak({});", ps_quote(text)));
    script
}

/// Speak `text` with the OS engine, blocking until finished.
pub fn speak(text: &str, voice_id: Option<&str>) -> Result<(), String> {
    match speak_cancellable(text, voice_id, &AtomicBool::new(false))? {
        SpeakOutcome::Done => Ok(()),
        SpeakOutcome::Cancelled => Err("cancelled".to_string()),
    }
}

/// [`speak`] with cooperative cancellation: when `cancel` flips, the speech
/// process is killed and [`SpeakOutcome::Cancelled`] is returned.
pub fn speak_cancellable(
    text: &str,
    voice_id: Option<&str>,
    cancel: &AtomicBool,
) -> Result<SpeakOutcome, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(SpeakOutcome::Done);
    }
    let mut child = spawn_speech_process(text, voice_id)?;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => return Ok(SpeakOutcome::Done),
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(SpeakOutcome::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(e) => return Err(format!("TTS process error: {e}")),
        }
    }
}

#[cfg(target_os = "macos")]
fn spawn_speech_process(text: &str, voice_id: Option<&str>) -> Result<Child, String> {
    mac_say_command(text, voice_id)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("OS TTS (`say`) is unavailable: {e}"))
}

#[cfg(target_os = "windows")]
fn spawn_speech_process(text: &str, voice_id: Option<&str>) -> Result<Child, String> {
    let script = windows_speak_command(text, voice_id);
    Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("OS TTS (PowerShell System.Speech) is unavailable: {e}"))
}

#[cfg(target_os = "linux")]
fn spawn_speech_process(text: &str, _voice_id: Option<&str>) -> Result<Child, String> {
    // speech-dispatcher first (`--wait` blocks until spoken), then espeak-ng.
    if Command::new("spd-say")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .is_ok()
    {
        if let Ok(mut child) = Command::new("spd-say")
            .arg("--wait")
            .arg(text)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            // Verify spd-say actually ran (spawn success ≠ binary present behind
            // some wrappers); a fast non-zero exit falls through to espeak-ng.
            std::thread::sleep(Duration::from_millis(120));
            match child.try_wait() {
                Ok(Some(status)) if !status.success() => {
                    let _ = child.wait();
                }
                Ok(_) => return Ok(child),
                Err(e) => return Err(format!("TTS process error: {e}")),
            }
        }
    }
    if let Ok(child) = Command::new("espeak-ng")
        .arg(text)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        return Ok(child);
    }
    Err("No OS text-to-speech engine found (install speech-dispatcher or espeak-ng).".to_string())
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;

    #[test]
    fn say_command_includes_voice_and_text() {
        let cmd = mac_say_command("hello", Some("Samantha"));
        let args: Vec<_> = cmd
            .get_args()
            .map(|s| s.to_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(args, vec!["-v", "Samantha", "hello"]);
    }

    #[test]
    fn say_command_without_voice() {
        let cmd = mac_say_command("hello", None);
        let args: Vec<_> = cmd
            .get_args()
            .map(|s| s.to_str().unwrap_or_default().to_string())
            .collect();
        assert_eq!(args, vec!["hello"]);
    }
}

#[cfg(test)]
#[cfg(target_os = "windows")]
mod tests {
    use super::*;

    #[test]
    fn powershell_script_escapes_quotes() {
        let script = windows_speak_command("it's a test", Some("O'Neil"));
        assert!(script.contains("'it''s a test'"));
        assert!(script.contains("'O''Neil'"));
    }
}

#[cfg(test)]
#[cfg(target_os = "windows")]
mod ps_quote_tests {
    use super::ps_quote;

    #[test]
    fn ps_quote_doubles_single_quotes() {
        assert_eq!(ps_quote("a'b"), "'a''b'");
        assert_eq!(ps_quote("plain"), "'plain'");
    }
}
