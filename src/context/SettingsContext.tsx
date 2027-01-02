import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
} from 'react';
import { useAsyncFn } from 'react-use';
import { getLogger } from '../lib/logger';
import {
  settingsService,
  Settings,
  ServiceConfig,
  CustomOpenAIProvider,
  AdvancedSettings,
  DisplaySettings,
  SystemSettings,
  ContextStrategy,
  ExperimentalSettings,
  VoiceSettings,
  DEFAULT_SETTING,
  type ToolLoopRecoveryPolicy,
  type MessageLayoutStyle,
} from '@/lib/services/settings-service';
import { markStartupMilestone } from '@/lib/performance/startup-metrics';
import i18n from '@/lib/i18n';

const logger = getLogger('SettingsContext');

// Re-export types for backward compatibility
export type {
  Settings,
  ServiceConfig,
  CustomOpenAIProvider,
  AdvancedSettings,
  DisplaySettings,
  SystemSettings,
  ContextStrategy,
  ExperimentalSettings,
  VoiceSettings,
  ToolLoopRecoveryPolicy,
  MessageLayoutStyle,
};
export { DEFAULT_SETTING };

interface SettingsContextType {
  value: Settings;
  update: (settings: Partial<Settings>) => Promise<void>;
  /** Reloads settings from storage after an external write (#3662 import). */
  reload: () => Promise<void>;
  isLoading: boolean;
  error: Error | null;
}

interface SettingModalViewContextType {
  isOpen: boolean;
  toggleOpen: () => void;
}

export const SettingModalViewContext =
  createContext<SettingModalViewContextType>({
    isOpen: false,
    toggleOpen: () => {},
  });

export const SettingsContext = createContext<SettingsContextType | undefined>(
  undefined,
);

export function SettingsProvider({ children }: { children: React.ReactNode }) {
  const [openSettingModal, setOpenSettingModal] = useState(false);

  // Use the singleton service instance
  // const settingsService = useMemo(() => new LocalSettingsService(), []);
  // We can use the imported singleton directly, but to keep the variable name consistent in scope:
  // const svc = settingsService;
  // Actually, the useAsyncFn below uses `settingsService` variable.
  // I will just use the imported one directly in the hook dependency array.

  const [{ value, loading, error }, load] = useAsyncFn(async () => {
    const settings = await settingsService.getSettings();
    return settings;
  }, [settingsService]);

  useEffect(() => {
    load();
  }, [load]);

  // Children render only once settings have loaded: `advanced` has no frontend
  // default (Rust owns it). A failed reload keeps the last loaded settings.
  const [loaded, setLoaded] = useState<Settings | null>(null);
  useEffect(() => {
    if (value) {
      setLoaded(value);
    }
  }, [value]);

  useEffect(() => {
    if (loading) {
      return;
    }

    markStartupMilestone('settings-settled', error ? 'error' : 'ready');
  }, [loading, error]);

  useEffect(() => {
    if (loading || !value) {
      return;
    }

    const savedLanguage = value.uiLanguage || DEFAULT_SETTING.uiLanguage;
    if (savedLanguage !== i18n.language) {
      i18n.changeLanguage(savedLanguage).catch((err: unknown) => {
        logger.error('Failed to sync i18n language from settings', err);
      });
    }
  }, [loading, value, i18n]);

  // Update method
  const update = useCallback(
    async (settings: Partial<Settings>) => {
      try {
        await settingsService.updateSettings(settings);
        await load();
      } catch (e) {
        logger.error('Failed to update settings', e);
        throw e;
      }
    },
    [load, settingsService],
  );

  // Reload method: re-reads settings after a write that bypassed `update`
  // (the #3662 settings import stores keys directly in Rust).
  const reload = useCallback(async () => {
    await load();
  }, [load]);

  const contextValue: SettingsContextType | null = useMemo(() => {
    if (!loaded) {
      return null;
    }
    return {
      value: loaded,
      isLoading: loading,
      update,
      reload,
      error: error ?? null,
    };
  }, [loaded, loading, update, reload, error]);

  const modalViewContextValue: SettingModalViewContextType = useMemo(() => {
    return {
      isOpen: openSettingModal,
      toggleOpen: () => setOpenSettingModal((prev) => !prev),
    };
  }, [openSettingModal]);

  if (!contextValue) {
    // Only when the settings DB cannot be read; there is no default to fall back to.
    return error ? (
      <div role="alert" data-testid="settings-load-failure">
        <p>{i18n.t('settings.loadFailedTitle', 'Failed to load settings')}</p>
        <p>
          {i18n.t(
            'settings.loadFailedBody',
            'Settings could not be read from storage.',
          )}{' '}
          {error.message}
        </p>
      </div>
    ) : null;
  }

  return (
    <SettingModalViewContext.Provider value={modalViewContextValue}>
      <SettingsContext.Provider value={contextValue}>
        {children}
      </SettingsContext.Provider>
    </SettingModalViewContext.Provider>
  );
}

export const useSettings = () => {
  const context = useContext(SettingsContext);
  if (!context) {
    throw new Error('useSettings must be used within a SettingsProvider');
  }
  return context;
};
