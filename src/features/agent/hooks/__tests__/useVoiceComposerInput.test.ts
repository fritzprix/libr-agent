import { act, renderHook, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import en from '@/locales/en/common.json';
import {
  recordVoiceClip,
  stopVoiceRecording,
  onVoiceLevel,
  type VoiceRecordClip,
} from '@/lib/backend/voice';

vi.mock('@/lib/backend/voice', () => ({
  recordVoiceClip: vi.fn(),
  stopVoiceRecording: vi.fn(),
  onVoiceLevel: vi.fn(() => Promise.resolve(() => undefined)),
  finishVoiceListening: vi.fn(),
  cancelVoiceConverse: vi.fn(),
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useOptionalAgentSessionState: () => ({ session: { id: 'session-1' } }),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => {
      const value = key
        .split('.')
        .reduce<unknown>(
          (node, part) =>
            node && typeof node === 'object'
              ? (node as Record<string, unknown>)[part]
              : undefined,
          en,
        );
      return typeof value === 'string' ? value : `missing:${key}`;
    },
  }),
}));

const toastError = vi.hoisted(() => vi.fn());
vi.mock('sonner', () => ({ toast: { error: toastError } }));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({ info: vi.fn(), warn: vi.fn(), error: vi.fn(), debug: vi.fn() }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({ value: { voice: { micDeviceId: 'mic-1' } } }),
}));

const { useVoiceComposerInput } = await import('../useVoiceComposerInput');

function setLevel(payload: Record<string, unknown>) {
  const handler = (onVoiceLevel as unknown as ReturnType<typeof vi.fn>).mock
    .calls.find((call) => typeof call[0] === 'function')?.[0] as
    | ((payload: Record<string, unknown>) => void)
    | undefined;
  act(() => {
    handler?.(payload);
  });
}

describe('useVoiceComposerInput (#3890)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(onVoiceLevel).mockImplementation(() =>
      Promise.resolve(() => undefined),
    );
  });

  it('is enabled when a session exists and the proxy is ready', () => {
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );

    expect(result.current.isMicDisabled).toBe(false);
    expect(result.current.isRecording).toBe(false);
  });

  it('is disabled without a session or without proxy readiness', () => {
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: undefined,
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );
    expect(result.current.isMicDisabled).toBe(true);

    const { result: result2 } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: false,
        sendChatText: vi.fn(),
      }),
    );
    expect(result2.current.isMicDisabled).toBe(true);
  });

  it('start records a clip on the selected microphone', async () => {
    vi.mocked(recordVoiceClip).mockReturnValue(new Promise(() => undefined));
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });

    expect(result.current.isRecording).toBe(true);
    expect(recordVoiceClip).toHaveBeenCalledWith('mic-1', true);
  });

  it('finish sends "[voice input]: transcript" with the audio part and preserves the draft', async () => {
    let resolveClip!: (value: VoiceRecordClip) => void;
    vi.mocked(recordVoiceClip).mockReturnValue(
      new Promise<VoiceRecordClip>((resolve) => {
        resolveClip = resolve;
      }),
    );
    const sendChatText = vi.fn();
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText,
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });
    await act(async () => {
      await result.current.toggleRecording();
    });

    expect(stopVoiceRecording).toHaveBeenCalledWith('finish');

    await act(async () => {
      resolveClip({ status: 'ok', transcript: ' hello ', wavBase64: 'AAA' });
    });
    await waitFor(() => expect(sendChatText).toHaveBeenCalledTimes(1));

    expect(sendChatText).toHaveBeenCalledWith(
      '[voice input]: hello',
      [{ type: 'audio', data: 'AAA', mimeType: 'audio/wav' }],
      { preserveInput: true },
    );
    expect(result.current.isRecording).toBe(false);
  });

  it('sends the bare marker when no transcript is available', async () => {
    let resolveClip!: (value: VoiceRecordClip) => void;
    vi.mocked(recordVoiceClip).mockReturnValue(
      new Promise<VoiceRecordClip>((resolve) => {
        resolveClip = resolve;
      }),
    );
    const sendChatText = vi.fn();
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText,
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });
    await act(async () => {
      await result.current.toggleRecording();
    });
    await act(async () => {
      resolveClip({ status: 'ok', transcript: null, wavBase64: 'AAA' });
    });

    await waitFor(() => expect(sendChatText).toHaveBeenCalledTimes(1));
    expect(sendChatText).toHaveBeenCalledWith(
      '[voice input]',
      [{ type: 'audio', data: 'AAA', mimeType: 'audio/wav' }],
      { preserveInput: true },
    );
  });

  it('cancel discards the clip and does not send', async () => {
    let resolveClip!: (value: VoiceRecordClip) => void;
    vi.mocked(recordVoiceClip).mockReturnValue(
      new Promise<VoiceRecordClip>((resolve) => {
        resolveClip = resolve;
      }),
    );
    const sendChatText = vi.fn();
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText,
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });
    await act(async () => {
      await result.current.cancelRecording();
    });

    expect(stopVoiceRecording).toHaveBeenCalledWith('cancel');

    await act(async () => {
      resolveClip({
        status: 'cancelled',
        transcript: null,
        wavBase64: '',
      });
    });

    expect(sendChatText).not.toHaveBeenCalled();
    expect(result.current.isRecording).toBe(false);
  });

  it('Escape cancels the recording', async () => {
    vi.mocked(recordVoiceClip).mockReturnValue(new Promise(() => undefined));
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });
    act(() => {
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    });

    expect(stopVoiceRecording).toHaveBeenCalledWith('cancel');
  });

  it('tracks the composer level while recording and ignores foreign events', async () => {
    vi.mocked(recordVoiceClip).mockReturnValue(new Promise(() => undefined));
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });
    expect(result.current.isRecording).toBe(true);

    // Wrong target: converse levels never reach the composer meter.
    setLevel({ target: 'converse', sessionId: 'session-1', level: 0.9 });
    expect(result.current.level).toBe(0);

    // Wrong session.
    setLevel({ target: 'composer', sessionId: 'other', level: 0.9 });
    expect(result.current.level).toBe(0);

    // Matching composer event updates the meter.
    setLevel({ target: 'composer', sessionId: 'session-1', level: 0.6 });
    expect(result.current.level).toBe(0.6);
  });

  it('toasts and stops recording when the backend call fails', async () => {
    vi.mocked(recordVoiceClip).mockRejectedValue(new Error('no mic'));
    const { result } = renderHook(() =>
      useVoiceComposerInput({
        sessionId: 'session-1',
        isProxyReady: true,
        sendChatText: vi.fn(),
      }),
    );

    await act(async () => {
      await result.current.toggleRecording();
    });

    expect(toastError).toHaveBeenCalled();
    expect(result.current.isRecording).toBe(false);
  });
});