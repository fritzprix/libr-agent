import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { VoiceSettings } from '@/lib/generated/VoiceSettings';
import VoiceTab from '../VoiceTab';

import en from '@/locales/en/common.json';

// Test-side key resolver for assertions (the component mock below has its
// own copy inside the vi.mock factory).
function lookup(key: string, params?: Record<string, unknown>): string {
  const value = key
    .split('.')
    .reduce<unknown>(
      (node, part) =>
        node && typeof node === 'object'
          ? (node as Record<string, unknown>)[part]
          : undefined,
      en,
    );
  if (typeof value !== 'string') {
    return `missing:${key}`;
  }
  if (!params) {
    return value;
  }
  return value.replace(/\{\{(\w+)\}\}/g, (match, name) =>
    params[name] !== undefined ? String(params[name]) : match,
  );
}

const mocks = vi.hoisted(() => ({
  listVoicePacks: vi.fn(),
  downloadVoicePack: vi.fn(),
  deleteVoicePack: vi.fn(),
  listVoiceInputDevices: vi.fn(),
  listTtsVoices: vi.fn(),
  testMic: vi.fn(),
  testTts: vi.fn(),
  downloadProgressHandler: undefined as
    | ((payload: Record<string, unknown>) => void)
    | undefined,
}));

vi.mock('@/lib/backend/voice', () => ({
  listVoicePacks: (...args: unknown[]) => mocks.listVoicePacks(...args),
  downloadVoicePack: (...args: unknown[]) => mocks.downloadVoicePack(...args),
  deleteVoicePack: (...args: unknown[]) => mocks.deleteVoicePack(...args),
  listVoiceInputDevices: (...args: unknown[]) =>
    mocks.listVoiceInputDevices(...args),
  listTtsVoices: (...args: unknown[]) => mocks.listTtsVoices(...args),
  testMic: (...args: unknown[]) => mocks.testMic(...args),
  testTts: (...args: unknown[]) => mocks.testTts(...args),
  onVoiceDownloadProgress: (handler: (payload: Record<string, unknown>) => void) => {
    mocks.downloadProgressHandler = handler;
    return Promise.resolve(() => {
      mocks.downloadProgressHandler = undefined;
    });
  },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

// Resolve keys against the real English locale so a missing key fails here.
// `t` must keep a stable identity across renders: VoiceTab's load effect
// depends on it, and a fresh function each render would loop the effect.
vi.mock('react-i18next', async () => {
  const { default: en } = await import('@/locales/en/common.json');
  function lookup(key: string, params?: Record<string, unknown>): string {
    const value = key
      .split('.')
      .reduce<unknown>(
        (node, part) =>
          node && typeof node === 'object'
            ? (node as Record<string, unknown>)[part]
            : undefined,
        en,
      );
    if (typeof value !== 'string') {
      return `missing:${key}`;
    }
    if (!params) {
      return value;
    }
    return value.replace(/\{\{(\w+)\}\}/g, (match, name) =>
      params[name] !== undefined ? String(params[name]) : match,
    );
  }
  const t = (key: string, fallbackOrParams?: unknown, maybeParams?: unknown) => {
    // Support both t(key, fallback) and t(key, params) call shapes.
    if (typeof fallbackOrParams === 'string' && maybeParams === undefined) {
      const resolved = lookup(key);
      return resolved.startsWith('missing:') ? fallbackOrParams : resolved;
    }
    const params =
      typeof fallbackOrParams === 'object' && fallbackOrParams !== null
        ? (fallbackOrParams as Record<string, unknown>)
        : ((maybeParams as Record<string, unknown>) ?? undefined);
    const resolved = lookup(key, params);
    return resolved.startsWith('missing:')
      ? typeof fallbackOrParams === 'string'
        ? fallbackOrParams
        : key
      : resolved;
  };
  return { useTranslation: () => ({ t }) };
});

const BASE_VOICE_SETTINGS: VoiceSettings = {
  asrLanguage: null,
  micDeviceId: null,
  ttsVoiceId: null,
};

function makePack(overrides: Partial<{
  id: string;
  languages: string[];
  bytes: number;
  installed: boolean;
}> = {}) {
  return {
    id: overrides.id ?? 'ko',
    languages: overrides.languages ?? ['ko'],
    version: 1,
    fileName: 'ko.tzf',
    bytes: overrides.bytes ?? 34 * 1024 * 1024,
    sha256: 'abc',
    installed: overrides.installed ?? false,
    installedLang: overrides.installed ? 'ko' : null,
  };
}

function renderTab(
  voiceSettings: VoiceSettings = BASE_VOICE_SETTINGS,
  onChange = vi.fn(),
) {
  render(<VoiceTab voiceSettings={voiceSettings} onChange={onChange} />);
  return onChange;
}

describe('VoiceTab (#3890)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.downloadProgressHandler = undefined;
    mocks.listVoicePacks.mockResolvedValue([makePack()]);
    mocks.listVoiceInputDevices.mockResolvedValue([
      { id: 'mic-1', name: 'Built-in Microphone', isDefault: true },
    ]);
    mocks.listTtsVoices.mockResolvedValue([]);
    mocks.downloadVoicePack.mockResolvedValue(makePack({ installed: true }));
    mocks.deleteVoicePack.mockResolvedValue(undefined);
    mocks.testMic.mockResolvedValue({ peakLevel: 0.42, seconds: 3 });
    mocks.testTts.mockResolvedValue(undefined);
  });

  it('lists packs with size and install state', async () => {
    renderTab();

    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );
    expect(mocks.listVoicePacks).toHaveBeenCalledTimes(1);
    const row = screen.getByTestId('voice-pack-row-ko');
    expect(row).toHaveTextContent('한국어');
    expect(row).toHaveTextContent('34.0 MB');
    expect(row).toHaveTextContent(lookup('settings.voice.packs.notInstalled'));
    expect(
      screen.getByTestId('voice-pack-download-ko'),
    ).toBeInTheDocument();
    expect(
      screen.queryByTestId('voice-pack-delete-ko'),
    ).not.toBeInTheDocument();
  });

  it('downloads a pack, shows progress, and refreshes on done', async () => {
    renderTab();
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    fireEvent.click(screen.getByTestId('voice-pack-download-ko'));
    expect(mocks.downloadVoicePack).toHaveBeenCalledWith('ko');

    expect(mocks.downloadProgressHandler).toBeDefined();
    mocks.downloadProgressHandler?.({
      lang: 'ko',
      receivedBytes: 512,
      totalBytes: 1024,
      percent: 50,
      state: 'downloading',
    });
    await waitFor(() =>
      expect(
        screen.getByTestId('pack-progress-ko'),
      ).toHaveTextContent(
        lookup('settings.voice.packs.state.downloading', { percent: 50 }),
      ),
    );

    // The done event triggers a pack list refresh.
    mocks.downloadProgressHandler?.({
      lang: 'ko',
      receivedBytes: 1024,
      totalBytes: 1024,
      percent: 100,
      state: 'done',
    });
    await waitFor(() =>
      expect(mocks.listVoicePacks).toHaveBeenCalledTimes(2),
    );
  });

  it('deletes an installed pack and refreshes', async () => {
    mocks.listVoicePacks.mockResolvedValue([
      makePack({ installed: true }),
    ]);
    renderTab();

    await waitFor(() =>
      expect(
        screen.getByTestId('voice-pack-delete-ko'),
      ).toBeInTheDocument(),
    );
    fireEvent.click(screen.getByTestId('voice-pack-delete-ko'));

    await waitFor(() =>
      expect(mocks.deleteVoicePack).toHaveBeenCalledWith('ko'),
    );
    await waitFor(() =>
      expect(mocks.listVoicePacks).toHaveBeenCalledTimes(2),
    );
  });

  it('reports the ASR language choice (follow app = null)', async () => {
    const onChange = renderTab();
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    const select = screen.getByLabelText(
      lookup('settings.voice.language.label'),
    );
    expect(select).toHaveValue('');

    fireEvent.change(select, { target: { value: 'ko' } });
    expect(onChange).toHaveBeenCalledWith({ asrLanguage: 'ko' });

    fireEvent.change(select, { target: { value: '' } });
    expect(onChange).toHaveBeenCalledWith({ asrLanguage: null });
  });

  it('reflects a saved ASR language in the select', async () => {
    renderTab({ ...BASE_VOICE_SETTINGS, asrLanguage: 'ja' });
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );
    expect(
      screen.getByLabelText(lookup('settings.voice.language.label')),
    ).toHaveValue('ja');
  });

  it('selects the microphone device and tests it', async () => {
    const onChange = renderTab();
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    const micSelect = screen.getByLabelText(
      lookup('settings.voice.microphone.deviceLabel'),
    );
    const options = Array.from(micSelect.querySelectorAll('option')).map(
      (option) => option.value,
    );
    expect(options).toEqual(['', 'mic-1']);

    fireEvent.change(micSelect, { target: { value: 'mic-1' } });
    expect(onChange).toHaveBeenCalledWith({ micDeviceId: 'mic-1' });

    fireEvent.click(screen.getByTestId('voice-test-mic'));
    await waitFor(() =>
      expect(mocks.testMic).toHaveBeenCalledWith(null),
    );
    await waitFor(() =>
      expect(screen.getByTestId('voice-mic-test-result')).toHaveTextContent(
        lookup('settings.voice.microphone.result', { percent: 42 }),
      ),
    );
  });

  it('tests the microphone with the selected device id', async () => {
    renderTab({ ...BASE_VOICE_SETTINGS, micDeviceId: 'mic-2' });
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    mocks.listVoiceInputDevices.mockResolvedValue([
      { id: 'mic-2', name: 'Headset Mic', isDefault: false },
    ]);
    fireEvent.click(screen.getByTestId('voice-test-mic'));

    await waitFor(() => expect(mocks.testMic).toHaveBeenCalledWith('mic-2'));
  });

  it('hides the TTS voice select when no system voices exist and still tests TTS', async () => {
    renderTab();
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    expect(
      screen.queryByLabelText(lookup('settings.voice.tts.voiceLabel')),
    ).not.toBeInTheDocument();
    expect(
      screen.getByText(lookup('settings.voice.tts.noVoices')),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('voice-test-tts'));
    await waitFor(() =>
      expect(mocks.testTts).toHaveBeenCalledWith(
        lookup('settings.voice.tts.sampleText'),
        null,
      ),
    );
  });

  it('selects a TTS voice and passes it to the test', async () => {
    mocks.listTtsVoices.mockResolvedValue([
      { id: 'voice-1', name: 'Google Korean', isDefault: true },
    ]);
    const onChange = renderTab();
    await waitFor(() =>
      expect(screen.getByTestId('voice-pack-row-ko')).toBeInTheDocument(),
    );

    const ttsSelect = screen.getByLabelText(
      lookup('settings.voice.tts.voiceLabel'),
    );
    fireEvent.change(ttsSelect, { target: { value: 'voice-1' } });
    expect(onChange).toHaveBeenCalledWith({ ttsVoiceId: 'voice-1' });

    fireEvent.click(screen.getByTestId('voice-test-tts'));
    await waitFor(() =>
      expect(mocks.testTts).toHaveBeenCalledWith(
        lookup('settings.voice.tts.sampleText'),
        null,
      ),
    );
  });

  it('shows a load error when the pack list fails', async () => {
    mocks.listVoicePacks.mockRejectedValue(new Error('offline'));
    renderTab();

    await waitFor(() =>
      expect(screen.getByTestId('packs-load-error')).toHaveTextContent(
        lookup('settings.voice.packs.loadError'),
      ),
    );
  });
});