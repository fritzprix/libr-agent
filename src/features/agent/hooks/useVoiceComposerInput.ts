import { useCallback, useEffect, useRef, useState } from 'react';
import type { UnlistenFn } from '@tauri-apps/api/event';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import { getLogger } from '@/lib/logger';
import { useSettings } from '@/hooks/use-settings';
import type { MCPContent } from '@/lib/mcp';
import {
  onVoiceLevel,
  recordVoiceClip,
  stopVoiceRecording,
  type VoiceRecordClip,
} from '@/lib/backend/voice';

const logger = getLogger('useVoiceComposerInput');

/**
 * Wire marker for voice input messages (#3890). The backend's fallback
 * detection (FR-8) keys off this exact English literal, so the wire prefix
 * is never localized: `[voice input]: {transcript}` or `[voice input]`.
 */
export const VOICE_INPUT_MARKER = '[voice input]';

interface UseVoiceComposerInputOptions {
  /** Session the recorded clip is sent to; recording is disabled without it. */
  sessionId?: string;
  /** When false, recording cannot start until the session is ready. */
  isProxyReady: boolean;
  /** Extra guard (e.g. session hydrating). */
  isDisabled?: boolean;
  /** The existing chat send path, extended with extra content parts (#3890). */
  sendChatText: (
    text: string,
    extraContentParts?: MCPContent[],
    options?: { preserveInput?: boolean },
  ) => Promise<boolean>;
}

export interface UseVoiceComposerInputResult {
  /** True while a composer recording is in flight. */
  isRecording: boolean;
  /** Latest microphone RMS level (0..1) while recording. */
  level: number;
  /** True when the mic button must not start a recording. */
  isMicDisabled: boolean;
  /** Mic button click: start recording, or finish the active one. */
  toggleRecording: () => void;
  /** End the active recording without sending (Esc / cancel button). */
  cancelRecording: () => void;
}

/**
 * Composer voice input (#3890, FR-7): click-to-record through the blocking
 * `voice_record_clip` command, re-click to finish, Esc/cancel to discard.
 * When a clip resolves it is sent immediately through the existing chat
 * submit path as `[voice input]: {transcript}` + the WAV audio part; a
 * cancelled clip is dropped silently.
 */
export function useVoiceComposerInput({
  sessionId,
  isProxyReady,
  isDisabled = false,
  sendChatText,
}: UseVoiceComposerInputOptions): UseVoiceComposerInputResult {
  const { t } = useTranslation();
  const { value: settings } = useSettings();
  const [isRecording, setIsRecording] = useState(false);
  const [level, setLevel] = useState(0);
  // The pending `voice_record_clip` promise; also the guard against a stale
  // clip resolving after the user already started the next recording.
  const recordPromiseRef = useRef<Promise<VoiceRecordClip> | null>(null);
  const isRecordingRef = useRef(false);

  const isMicDisabled = isDisabled || !sessionId || !isProxyReady;

  const handleClip = useCallback(
    async (clip: VoiceRecordClip) => {
      isRecordingRef.current = false;
      setIsRecording(false);
      setLevel(0);
      recordPromiseRef.current = null;

      if (clip.status === 'cancelled') {
        return;
      }

      const transcript = clip.transcript?.trim() ?? '';
      const text = transcript
        ? `${VOICE_INPUT_MARKER}: ${transcript}`
        : VOICE_INPUT_MARKER;
      const audioPart: MCPContent = {
        type: 'audio',
        data: clip.wavBase64,
        mimeType: 'audio/wav',
      };
      // Auto-send with no review step; the typed draft is preserved (#3890).
      await sendChatText(text, [audioPart], { preserveInput: true });
    },
    [sendChatText],
  );

  const startRecording = useCallback(() => {
    if (isRecordingRef.current || isMicDisabled) {
      return;
    }
    isRecordingRef.current = true;
    setIsRecording(true);
    setLevel(0);

    const promise = recordVoiceClip(settings.voice?.micDeviceId ?? null, true);
    recordPromiseRef.current = promise;
    promise
      .then((clip) => {
        // A newer recording (or cancel) may already own the ref; ignore stale clips.
        if (recordPromiseRef.current !== promise) {
          return;
        }
        void handleClip(clip);
      })
      .catch((error) => {
        if (recordPromiseRef.current !== promise) {
          return;
        }
        logger.error('Voice recording failed', error);
        isRecordingRef.current = false;
        setIsRecording(false);
        setLevel(0);
        recordPromiseRef.current = null;
        toast.error(t('agent.voice.recordFailed', 'Voice recording failed.'));
      });
  }, [handleClip, isMicDisabled, settings.voice?.micDeviceId, t]);

  const cancelRecording = useCallback(() => {
    if (!isRecordingRef.current) {
      return;
    }
    void stopVoiceRecording('cancel');
  }, []);

  const toggleRecording = useCallback(() => {
    if (isRecordingRef.current) {
      void stopVoiceRecording('finish');
      return;
    }
    startRecording();
  }, [startRecording]);

  // Live level while recording (composer target only).
  useEffect(() => {
    if (!isRecording) {
      return;
    }
    let active = true;
    let unlisten: UnlistenFn | undefined;
    onVoiceLevel((payload) => {
      if (!active || payload.target !== 'composer') {
        return;
      }
      if (
        payload.sessionId !== undefined &&
        sessionId !== undefined &&
        payload.sessionId !== sessionId
      ) {
        return;
      }
      setLevel(payload.level);
    })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch((error) =>
        logger.warn('Failed to subscribe to composer voice levels', error),
      );
    return () => {
      active = false;
      unlisten?.();
    };
  }, [isRecording, sessionId]);

  // Esc discards the active recording (the workflow Cancel handler keeps its
  // own meaning; cancelling both at once is acceptable while a turn runs).
  useEffect(() => {
    if (!isRecording) {
      return;
    }
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') {
        return;
      }
      event.preventDefault();
      cancelRecording();
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isRecording, cancelRecording]);

  // Never leave the microphone hot when the composer unmounts.
  useEffect(() => {
    return () => {
      if (isRecordingRef.current) {
        void stopVoiceRecording('cancel');
      }
    };
  }, []);

  return {
    isRecording,
    level,
    isMicDisabled,
    toggleRecording,
    cancelRecording,
  };
}
