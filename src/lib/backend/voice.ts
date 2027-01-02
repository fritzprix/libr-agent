import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { safeInvoke } from './core';

// ========================================
// Local Voice (#3890)
// Typed wrappers for the local voice commands (speech recognition packs,
// microphone/TTS devices, composer recording) and the three voice events
// the backend emits while recording. Follows the `safeInvoke` convention
// of the other backend modules so logging and error handling stay uniform.
// ========================================

/** One downloadable speech recognition language pack. */
export interface VoicePackInfo {
  /** Pack id, e.g. "ko", "fr-de", "en-es-it-pt". */
  id: string;
  /** Language codes the pack covers, e.g. ["fr", "de"]. */
  languages: string[];
  /** Model file version. */
  version: number;
  /** Release asset file name. */
  fileName: string;
  /** Pack size in bytes. */
  bytes: number;
  sha256: string;
  installed: boolean;
  /** UI language code that resolves to this pack when installed. */
  installedLang: string | null;
}

/** An audio input/output device (microphone or OS TTS voice). */
export interface VoiceDeviceInfo {
  id: string;
  name: string;
  isDefault: boolean;
}

/** Result of a short microphone sample used by the settings Test mic button. */
export interface VoiceMicTestResult {
  /** Peak RMS level, 0..1. */
  peakLevel: number;
  /** Sample duration in seconds. */
  seconds: number;
}

/** Result of one composer voice recording (`voice_record_clip`). */
export interface VoiceRecordClip {
  /** Base64 of a 16 kHz mono WAV. */
  wavBase64: string;
  /** null when no speech or the language pack is not installed. */
  transcript: string | null;
  status: 'ok' | 'timeout' | 'cancelled';
}

/** How an active composer recording should end. */
export type VoiceRecordingStopMode = 'finish' | 'cancel';

/** `voice:download-progress` payload. */
export interface VoiceDownloadProgress {
  lang: string;
  receivedBytes: number;
  totalBytes: number | null;
  percent: number | null;
  state: 'downloading' | 'verifying' | 'installing' | 'done' | 'error';
  error?: string;
}

/** `voice:level` payload — RMS 0..1 while recording, for waveform bars. */
export interface VoiceLevelEvent {
  target: 'converse' | 'composer';
  sessionId?: string;
  level: number;
}

/** `voice:converse-state` payload — the live state of one voice conversation. */
export interface VoiceConverseStateEvent {
  sessionId: string;
  phase:
    | 'speaking'
    | 'listening'
    | 'transcribing'
    | 'done'
    | 'cancelled'
    | 'error';
  /** The tool's `speech` arg while speaking/listening. */
  speech: string | null;
  /** Countdown in seconds while listening; null otherwise. */
  remainingSeconds: number | null;
  /** Set on `done`. */
  transcript?: string | null;
  /** Set on `error`. */
  error?: string;
}

/** Lists the available speech recognition language packs. */
export async function listVoicePacks(): Promise<VoicePackInfo[]> {
  return safeInvoke<VoicePackInfo[]>('voice_list_packs');
}

/**
 * Downloads, verifies, and installs the pack covering `lang`.
 * Emits `voice:download-progress` while running; never leaves a corrupt
 * install on failure.
 */
export async function downloadVoicePack(lang: string): Promise<VoicePackInfo> {
  return safeInvoke<VoicePackInfo>('voice_download_pack', { lang });
}

/** Removes the installed pack covering `lang`. */
export async function deleteVoicePack(lang: string): Promise<void> {
  return safeInvoke<void>('voice_delete_pack', { lang });
}

/** Lists microphone input devices. */
export async function listVoiceInputDevices(): Promise<VoiceDeviceInfo[]> {
  return safeInvoke<VoiceDeviceInfo[]>('voice_list_input_devices');
}

/** Lists OS TTS voices (may be empty on Linux). */
export async function listTtsVoices(): Promise<VoiceDeviceInfo[]> {
  return safeInvoke<VoiceDeviceInfo[]>('voice_list_tts_voices');
}

/** Speaks `text` once with the given OS TTS voice; blocks until finished. */
export async function testTts(
  text: string,
  voiceId?: string | null,
): Promise<void> {
  return safeInvoke<void>('voice_test_tts', { text, voiceId: voiceId ?? null });
}

/** Records a short microphone sample and returns its peak level. */
export async function testMic(
  deviceId?: string | null,
): Promise<VoiceMicTestResult> {
  return safeInvoke<VoiceMicTestResult>('voice_test_mic', {
    deviceId: deviceId ?? null,
  });
}

/**
 * Starts a composer recording and resolves when it ends (EPD silence,
 * hard timeout, or `voice_stop_recording`). Keep the returned promise
 * pending while recording.
 */
export async function recordVoiceClip(
  deviceId?: string | null,
  epd?: boolean,
): Promise<VoiceRecordClip> {
  return safeInvoke<VoiceRecordClip>('voice_record_clip', {
    deviceId: deviceId ?? null,
    epd: epd ?? true,
  });
}

/**
 * Ends the active composer recording. `finish` returns the clip; `cancel`
 * resolves it with `status: 'cancelled'` and empty audio.
 */
export async function stopVoiceRecording(
  mode: VoiceRecordingStopMode,
): Promise<void> {
  return safeInvoke<void>('voice_stop_recording', { mode });
}

/** Ends the active voice conversation recording early ("Done speaking"). */
export async function finishVoiceListening(): Promise<void> {
  return safeInvoke<void>('voice_finish_listening');
}

/** Cancels the active voice conversation (stops TTS + recording). */
export async function cancelVoiceConverse(): Promise<void> {
  return safeInvoke<void>('voice_cancel');
}

/** Subscribes to pack download progress; returns the unsubscribe function. */
export function onVoiceDownloadProgress(
  handler: (payload: VoiceDownloadProgress) => void,
): Promise<UnlistenFn> {
  return listen<VoiceDownloadProgress>('voice:download-progress', (event) =>
    handler(event.payload),
  );
}

/** Subscribes to recording level updates; returns the unsubscribe function. */
export function onVoiceLevel(
  handler: (payload: VoiceLevelEvent) => void,
): Promise<UnlistenFn> {
  return listen<VoiceLevelEvent>('voice:level', (event) =>
    handler(event.payload),
  );
}

/** Subscribes to voice conversation state changes; returns the unsubscribe function. */
export function onVoiceConverseState(
  handler: (payload: VoiceConverseStateEvent) => void,
): Promise<UnlistenFn> {
  return listen<VoiceConverseStateEvent>('voice:converse-state', (event) =>
    handler(event.payload),
  );
}
