import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { UnlistenFn } from '@tauri-apps/api/event';
import { Loader2, Mic, Trash2 } from 'lucide-react';
import { Button } from '@/components/ui';
import { getLogger } from '@/lib/logger';
import type { VoiceSettings } from '@/lib/generated/VoiceSettings';
import {
  deleteVoicePack,
  downloadVoicePack,
  listTtsVoices,
  listVoiceInputDevices,
  listVoicePacks,
  onVoiceDownloadProgress,
  testMic,
  testTts,
  type VoiceDeviceInfo,
  type VoiceDownloadProgress,
  type VoicePackInfo,
} from '@/lib/backend/voice';
import { LANGUAGE_OPTIONS } from './GeneralTab';

const logger = getLogger('VoiceTab');

interface VoiceTabProps {
  voiceSettings: VoiceSettings;
  onChange: (patch: Partial<VoiceSettings>) => void;
}

function formatSizeMiB(bytes: number): string {
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/** Native display name for a language code; native names are locale-independent. */
function languageDisplayName(code: string): string {
  return (
    LANGUAGE_OPTIONS.find((entry) => entry.value === code)?.fallback ?? code
  );
}

function VoiceTab({ voiceSettings, onChange }: VoiceTabProps) {
  const { t } = useTranslation('common');

  const [packs, setPacks] = useState<VoicePackInfo[] | null>(null);
  const [packsError, setPacksError] = useState<string | null>(null);
  const [progressByLang, setProgressByLang] = useState<
    Record<string, VoiceDownloadProgress>
  >({});

  const [inputDevices, setInputDevices] = useState<VoiceDeviceInfo[]>([]);
  const [devicesError, setDevicesError] = useState<string | null>(null);
  const [micTestPercent, setMicTestPercent] = useState<number | null>(null);
  const [isMicTesting, setIsMicTesting] = useState(false);
  const [micTestError, setMicTestError] = useState<string | null>(null);

  const [ttsVoices, setTtsVoices] = useState<VoiceDeviceInfo[]>([]);
  const [isTtsTesting, setIsTtsTesting] = useState(false);
  const [ttsTestError, setTtsTestError] = useState<string | null>(null);

  const refreshPacks = useCallback(async () => {
    try {
      const list = await listVoicePacks();
      setPacks(list);
      setPacksError(null);
    } catch (error) {
      logger.warn('Failed to load voice packs', error);
      setPacksError(
        t(
          'settings.voice.packs.loadError',
          'Could not load the language pack list.',
        ),
      );
    }
  }, [t]);

  useEffect(() => {
    void refreshPacks();
    listVoiceInputDevices()
      .then(setInputDevices)
      .catch((error) => {
        logger.warn('Failed to load microphone devices', error);
        setDevicesError(
          t(
            'settings.voice.microphone.loadError',
            'Could not load microphones.',
          ),
        );
      });
    listTtsVoices()
      .then(setTtsVoices)
      .catch((error) => {
        // TTS voice listing is best-effort; the OS default voice still works.
        logger.debug('Failed to load TTS voices', error);
        setTtsVoices([]);
      });
  }, [refreshPacks, t]);

  // Pack download progress (one download runs at a time; keyed by lang).
  useEffect(() => {
    let active = true;
    let unlisten: UnlistenFn | undefined;
    onVoiceDownloadProgress((payload) => {
      if (!active) {
        return;
      }
      setProgressByLang((prev) => ({ ...prev, [payload.lang]: payload }));
      if (payload.state === 'done' || payload.state === 'error') {
        void refreshPacks();
      }
    })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch((error) =>
        logger.warn('Failed to subscribe to download progress', error),
      );
    return () => {
      active = false;
      unlisten?.();
    };
  }, [refreshPacks]);

  const handleDownload = useCallback(async (pack: VoicePackInfo) => {
    const lang = pack.languages[0] ?? pack.id;
    try {
      await downloadVoicePack(lang);
    } catch (error) {
      // The backend reports failures through the progress event too; keep
      // the local state consistent so the row is not stuck "downloading".
      logger.warn('Voice pack download failed', error);
      setProgressByLang((prev) => ({
        ...prev,
        [lang]: {
          lang,
          receivedBytes: 0,
          totalBytes: null,
          percent: null,
          state: 'error',
          error: String(error),
        },
      }));
    }
  }, []);

  const handleDelete = useCallback(
    async (pack: VoicePackInfo) => {
      const lang = pack.languages[0] ?? pack.id;
      try {
        await deleteVoicePack(lang);
        await refreshPacks();
      } catch (error) {
        logger.warn('Voice pack delete failed', error);
        setPacksError(
          t(
            'settings.voice.packs.deleteError',
            'Could not delete the language pack.',
          ),
        );
      }
    },
    [refreshPacks, t],
  );

  const handleTestMic = useCallback(async () => {
    setIsMicTesting(true);
    setMicTestError(null);
    setMicTestPercent(null);
    try {
      const result = await testMic(voiceSettings.micDeviceId);
      setMicTestPercent(Math.round(result.peakLevel * 100));
    } catch (error) {
      logger.warn('Microphone test failed', error);
      setMicTestError(
        t(
          'settings.voice.microphone.testError',
          'Microphone test failed. Check the input device.',
        ),
      );
    } finally {
      setIsMicTesting(false);
    }
  }, [t, voiceSettings.micDeviceId]);

  const handleTestTts = useCallback(async () => {
    setIsTtsTesting(true);
    setTtsTestError(null);
    try {
      await testTts(
        t(
          'settings.voice.tts.sampleText',
          'Hello, this is a test of your voice output.',
        ),
        voiceSettings.ttsVoiceId,
      );
    } catch (error) {
      logger.warn('Voice output test failed', error);
      setTtsTestError(
        t('settings.voice.tts.testError', 'Voice output test failed.'),
      );
    } finally {
      setIsTtsTesting(false);
    }
  }, [t, voiceSettings.ttsVoiceId]);

  const renderPackProgress = (pack: VoicePackInfo) => {
    const lang = pack.languages[0] ?? pack.id;
    const progress = progressByLang[lang];
    if (!progress) {
      return null;
    }
    if (progress.state === 'error') {
      return (
        <p
          className="text-xs text-destructive"
          data-testid="pack-download-error"
        >
          {t('settings.voice.packs.state.error', 'Download failed')}
        </p>
      );
    }
    const stateLabel =
      progress.state === 'downloading'
        ? t(
            'settings.voice.packs.state.downloading',
            'Downloading… {{percent}}%',
            {
              percent: progress.percent ?? 0,
            },
          )
        : progress.state === 'verifying'
          ? t('settings.voice.packs.state.verifying', 'Checking the download…')
          : progress.state === 'installing'
            ? t('settings.voice.packs.state.installing', 'Installing…')
            : t('settings.voice.packs.state.done', 'Installed');
    return (
      <div
        className="flex w-40 flex-col gap-1"
        data-testid={`pack-progress-${lang}`}
      >
        <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
          <div
            className="h-full rounded-full bg-primary transition-[width]"
            style={{
              width:
                progress.state === 'downloading'
                  ? `${Math.min(100, Math.max(0, progress.percent ?? 0))}%`
                  : '100%',
            }}
          />
        </div>
        <span className="text-xs text-muted-foreground">{stateLabel}</span>
      </div>
    );
  };

  return (
    <div className="space-y-6">
      <div>
        <h3 className="text-lg font-medium text-foreground">
          {t('settings.tabs.voice', 'Voice')}
        </h3>
        <p className="mt-1 text-sm text-muted-foreground">
          {t(
            'settings.voice.description',
            'Set up offline speech recognition and voice output for voice input and voice conversations.',
          )}
        </p>
      </div>

      {/* Speech recognition language packs */}
      <div className="border-t pt-6">
        <h3 className="mb-1 text-lg font-medium text-foreground">
          {t('settings.voice.packs.title', 'Speech recognition language packs')}
        </h3>
        <p className="mb-4 text-sm text-muted-foreground">
          {t(
            'settings.voice.packs.description',
            'Download a pack for each language you speak. Packs work offline once installed.',
          )}
        </p>

        <div className="max-w-2xl space-y-2">
          {packsError ? (
            <p
              className="text-sm text-destructive"
              data-testid="packs-load-error"
            >
              {packsError}
            </p>
          ) : null}
          {packs === null && !packsError ? (
            <div className="flex items-center gap-2 text-sm text-muted-foreground">
              <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />
              {t('settings.voice.packs.loading', 'Loading…')}
            </div>
          ) : null}
          {(packs ?? []).map((pack) => {
            const lang = pack.languages[0] ?? pack.id;
            const progress = progressByLang[lang];
            const isDownloading =
              progress !== undefined &&
              progress.state !== 'error' &&
              progress.state !== 'done';
            return (
              <div
                key={pack.id}
                className="flex flex-wrap items-center justify-between gap-3 rounded-lg border border-border/70 px-4 py-3"
                data-testid={`voice-pack-row-${pack.id}`}
              >
                <div className="min-w-0">
                  <p className="text-sm font-medium text-foreground">
                    {pack.languages
                      .map((code) => languageDisplayName(code))
                      .join(' · ')}{' '}
                    <span className="text-muted-foreground">({pack.id})</span>
                  </p>
                  <p className="text-xs text-muted-foreground">
                    {formatSizeMiB(pack.bytes)}
                    {pack.installed ? (
                      <span
                        className="ml-2 rounded-full bg-success/10 px-2 py-0.5 text-success"
                        data-testid={`voice-pack-installed-${pack.id}`}
                      >
                        {t('settings.voice.packs.installed', 'Installed')}
                      </span>
                    ) : (
                      <span className="ml-2">
                        {t(
                          'settings.voice.packs.notInstalled',
                          'Not installed',
                        )}
                      </span>
                    )}
                  </p>
                </div>
                <div className="flex items-center gap-2">
                  {renderPackProgress(pack)}
                  {pack.installed ? (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="h-8 gap-1.5 text-xs"
                      onClick={() => void handleDelete(pack)}
                      data-testid={`voice-pack-delete-${pack.id}`}
                    >
                      <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                      {t('settings.voice.packs.delete', 'Delete')}
                    </Button>
                  ) : (
                    <Button
                      type="button"
                      size="sm"
                      className="h-8 text-xs"
                      disabled={isDownloading}
                      onClick={() => void handleDownload(pack)}
                      data-testid={`voice-pack-download-${pack.id}`}
                    >
                      {t('settings.voice.packs.download', 'Download')}
                    </Button>
                  )}
                </div>
              </div>
            );
          })}
        </div>

        {/* Active recognition language */}
        <div className="mt-6 max-w-md">
          <label
            htmlFor="voice-asr-language"
            className="mb-2 block font-medium text-muted-foreground"
          >
            {t('settings.voice.language.label', 'Speech recognition language')}
          </label>
          <select
            id="voice-asr-language"
            value={voiceSettings.asrLanguage ?? ''}
            onChange={(event) =>
              onChange({
                asrLanguage:
                  event.target.value === '' ? null : event.target.value,
              })
            }
            className="w-full max-w-xs rounded border border-border bg-background p-2 text-foreground"
          >
            <option value="">
              {t('settings.voice.language.followApp', 'Follow app language')}
            </option>
            {LANGUAGE_OPTIONS.map((option) => (
              <option key={option.value} value={option.value}>
                {t(option.labelKey, option.fallback)}
              </option>
            ))}
          </select>
          <p className="mt-2 text-xs text-muted-foreground">
            {t(
              'settings.voice.language.help',
              'Choose the language you speak. "Follow app language" uses the app\'s current language.',
            )}
          </p>
        </div>
      </div>

      {/* Microphone and voice output */}
      <div className="border-t pt-6">
        <h3 className="mb-4 text-lg font-medium text-foreground">
          {t('settings.voice.devices.title', 'Microphone and voice output')}
        </h3>

        <div className="max-w-2xl space-y-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <label
                htmlFor="voice-mic-device"
                className="mb-2 block font-medium text-muted-foreground"
              >
                <Mic className="mr-1.5 inline h-4 w-4" aria-hidden="true" />
                {t('settings.voice.microphone.deviceLabel', 'Input device')}
              </label>
              <select
                id="voice-mic-device"
                value={voiceSettings.micDeviceId ?? ''}
                onChange={(event) =>
                  onChange({
                    micDeviceId:
                      event.target.value === '' ? null : event.target.value,
                  })
                }
                className="w-full max-w-xs rounded border border-border bg-background p-2 text-foreground"
              >
                <option value="">
                  {t(
                    'settings.voice.microphone.systemDefault',
                    'System default microphone',
                  )}
                </option>
                {inputDevices.map((device) => (
                  <option key={device.id} value={device.id}>
                    {device.name}
                  </option>
                ))}
              </select>
              {devicesError ? (
                <p className="mt-1 text-xs text-destructive">{devicesError}</p>
              ) : null}
            </div>
            <div className="flex flex-col items-start gap-1">
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-8 gap-1.5 text-xs"
                disabled={isMicTesting}
                onClick={() => void handleTestMic()}
                data-testid="voice-test-mic"
              >
                {isMicTesting ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : null}
                {isMicTesting
                  ? t('settings.voice.microphone.testing', 'Listening…')
                  : t('settings.voice.microphone.test', 'Test microphone')}
              </Button>
              {micTestPercent !== null ? (
                <span
                  className="text-xs text-muted-foreground"
                  data-testid="voice-mic-test-result"
                >
                  {t(
                    'settings.voice.microphone.result',
                    'Loudness: {{percent}}%',
                    {
                      percent: micTestPercent,
                    },
                  )}
                </span>
              ) : null}
              {micTestError ? (
                <span className="text-xs text-destructive">{micTestError}</span>
              ) : null}
            </div>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <label
                htmlFor="voice-tts-voice"
                className="mb-2 block font-medium text-muted-foreground"
              >
                {t('settings.voice.tts.voiceLabel', 'System voice')}
              </label>
              {ttsVoices.length > 0 ? (
                <select
                  id="voice-tts-voice"
                  value={voiceSettings.ttsVoiceId ?? ''}
                  onChange={(event) =>
                    onChange({
                      ttsVoiceId:
                        event.target.value === '' ? null : event.target.value,
                    })
                  }
                  className="w-full max-w-xs rounded border border-border bg-background p-2 text-foreground"
                >
                  <option value="">
                    {t(
                      'settings.voice.tts.defaultVoice',
                      'System default voice',
                    )}
                  </option>
                  {ttsVoices.map((voice) => (
                    <option key={voice.id} value={voice.id}>
                      {voice.name}
                    </option>
                  ))}
                </select>
              ) : (
                <p className="text-sm text-muted-foreground">
                  {t(
                    'settings.voice.tts.noVoices',
                    'No system voices found. The system default voice is used.',
                  )}
                </p>
              )}
            </div>
            <div className="flex flex-col items-start gap-1">
              <Button
                type="button"
                variant="outline"
                size="sm"
                className="h-8 gap-1.5 text-xs"
                disabled={isTtsTesting}
                onClick={() => void handleTestTts()}
                data-testid="voice-test-tts"
              >
                {isTtsTesting ? (
                  <Loader2
                    className="h-3.5 w-3.5 animate-spin"
                    aria-hidden="true"
                  />
                ) : null}
                {isTtsTesting
                  ? t('settings.voice.tts.testing', 'Speaking…')
                  : t('settings.voice.tts.test', 'Test voice')}
              </Button>
              {ttsTestError ? (
                <span className="text-xs text-destructive">{ttsTestError}</span>
              ) : null}
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

export default VoiceTab;
