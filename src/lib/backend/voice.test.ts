import { beforeEach, describe, expect, it, vi } from 'vitest';

const mockSafeInvoke = vi.hoisted(() => vi.fn());
const mockListen = vi.hoisted(() => vi.fn());

vi.mock('./core', () => ({
  safeInvoke: (...args: unknown[]) => mockSafeInvoke(...args),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: (...args: unknown[]) => mockListen(...args),
}));

import {
  cancelVoiceConverse,
  deleteVoicePack,
  downloadVoicePack,
  finishVoiceListening,
  listTtsVoices,
  listVoiceInputDevices,
  listVoicePacks,
  onVoiceConverseState,
  onVoiceDownloadProgress,
  onVoiceLevel,
  recordVoiceClip,
  stopVoiceRecording,
  testMic,
  testTts,
} from './voice';

describe('voice backend bridge (#3890)', () => {
  beforeEach(() => {
    mockSafeInvoke.mockReset();
    mockListen.mockReset();
  });

  it('listVoicePacks invokes voice_list_packs', async () => {
    const packs = [
      {
        id: 'ko',
        languages: ['ko'],
        version: 1,
        fileName: 'ko.tzf',
        bytes: 1024,
        sha256: 'abc',
        installed: true,
        installedLang: 'ko',
      },
    ];
    mockSafeInvoke.mockResolvedValue(packs);

    await expect(listVoicePacks()).resolves.toEqual(packs);
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_list_packs');
  });

  it('downloadVoicePack passes the language code', async () => {
    mockSafeInvoke.mockResolvedValue({ id: 'ko' });

    await downloadVoicePack('ko');

    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_download_pack', {
      lang: 'ko',
    });
  });

  it('deleteVoicePack passes the language code', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await deleteVoicePack('ko');

    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_delete_pack', {
      lang: 'ko',
    });
  });

  it('listVoiceInputDevices invokes voice_list_input_devices', async () => {
    mockSafeInvoke.mockResolvedValue([
      { id: 'mic-1', name: 'Built-in Mic', isDefault: true },
    ]);

    await expect(listVoiceInputDevices()).resolves.toHaveLength(1);
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_list_input_devices');
  });

  it('listTtsVoices invokes voice_list_tts_voices', async () => {
    mockSafeInvoke.mockResolvedValue([]);

    await expect(listTtsVoices()).resolves.toEqual([]);
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_list_tts_voices');
  });

  it('testTts passes text and a nullable voice id', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await testTts('hello', null);
    expect(mockSafeInvoke).toHaveBeenLastCalledWith('voice_test_tts', {
      text: 'hello',
      voiceId: null,
    });

    await testTts('hello', 'voice-1');
    expect(mockSafeInvoke).toHaveBeenLastCalledWith('voice_test_tts', {
      text: 'hello',
      voiceId: 'voice-1',
    });
  });

  it('testMic defaults the device id to null', async () => {
    mockSafeInvoke.mockResolvedValue({ peakLevel: 0.5, seconds: 3 });

    await expect(testMic()).resolves.toEqual({ peakLevel: 0.5, seconds: 3 });
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_test_mic', {
      deviceId: null,
    });
  });

  it('recordVoiceClip enables endpoint detection by default', async () => {
    mockSafeInvoke.mockResolvedValue({
      wavBase64: 'AAA',
      transcript: 'hi',
      status: 'ok',
    });

    await expect(recordVoiceClip()).resolves.toEqual({
      wavBase64: 'AAA',
      transcript: 'hi',
      status: 'ok',
    });
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_record_clip', {
      deviceId: null,
      epd: true,
    });
  });

  it('recordVoiceClip forwards an explicit device id', async () => {
    mockSafeInvoke.mockResolvedValue({
      wavBase64: '',
      transcript: null,
      status: 'cancelled',
    });

    await recordVoiceClip('mic-1', false);

    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_record_clip', {
      deviceId: 'mic-1',
      epd: false,
    });
  });

  it('stopVoiceRecording passes the finish/cancel mode', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await stopVoiceRecording('finish');
    expect(mockSafeInvoke).toHaveBeenLastCalledWith('voice_stop_recording', {
      mode: 'finish',
    });

    await stopVoiceRecording('cancel');
    expect(mockSafeInvoke).toHaveBeenLastCalledWith('voice_stop_recording', {
      mode: 'cancel',
    });
  });

  it('finishVoiceListening and cancelVoiceConverse invoke their commands', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await finishVoiceListening();
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_finish_listening');

    await cancelVoiceConverse();
    expect(mockSafeInvoke).toHaveBeenCalledWith('voice_cancel');
  });

  it('event helpers subscribe to the three voice events', async () => {
    const unlisten = vi.fn();
    mockListen.mockResolvedValue(unlisten);

    const onDownload = vi.fn();
    const onLevel = vi.fn();
    const onConverse = vi.fn();

    await onVoiceDownloadProgress(onDownload);
    expect(mockListen).toHaveBeenCalledWith(
      'voice:download-progress',
      expect.any(Function),
    );

    await onVoiceLevel(onLevel);
    expect(mockListen).toHaveBeenCalledWith('voice:level', expect.any(Function));

    await onVoiceConverseState(onConverse);
    expect(mockListen).toHaveBeenCalledWith(
      'voice:converse-state',
      expect.any(Function),
    );

    // The listener callbacks forward the event payload to the handler and
    // return the unsubscribe function from `listen`.
    const downloadListener = mockListen.mock.calls[0][1];
    downloadListener({ payload: { lang: 'ko', state: 'done' } });
    expect(onDownload).toHaveBeenCalledWith({ lang: 'ko', state: 'done' });

    const levelListener = mockListen.mock.calls[1][1];
    levelListener({ payload: { target: 'composer', level: 0.5 } });
    expect(onLevel).toHaveBeenCalledWith({ target: 'composer', level: 0.5 });

    const converseListener = mockListen.mock.calls[2][1];
    converseListener({
      payload: { sessionId: 's1', phase: 'listening', speech: null, remainingSeconds: 10 },
    });
    expect(onConverse).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: 's1', phase: 'listening' }),
    );
  });
});