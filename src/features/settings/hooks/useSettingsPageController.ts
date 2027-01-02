import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import { mutate } from 'swr';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import { Mic, type LucideIcon } from 'lucide-react';
import { AIServiceProvider } from '@/lib/ai-service';
import { useSettings } from '@/hooks/use-settings';
import i18n from '@/lib/i18n';
import type {
  ContextStrategy,
  CustomOpenAIProvider,
  ServiceConfig,
  VoiceSettings,
} from '@/context/SettingsContext';
import { getLogger } from '@/lib/logger';
import { applyUiScale } from '@/lib/ui-scale';
import { dbUtils } from '@/lib/db/service';
import { restartApp } from '@/lib/backend';
import { factoryReset as backendFactoryReset } from '@/lib/backend/sessions';
import {
  networkSettingsChanged as hasNetworkSettingsChanged,
  restartRequiredSettingsChanged as hasRestartRequiredSettingsChanged,
} from './restart-required-settings';
import { useSettingsForm } from './useSettingsForm';

const logger = getLogger('useSettingsPageController');

const SETTINGS_TAB_VALUES = [
  'general',
  'ai-models',
  'chat-interface',
  'voice',
  'system',
  'advanced',
  'experimental',
  'dev',
] as const;

export const PROVIDER_ENTRIES = Object.values(AIServiceProvider).filter(
  (provider) => provider !== AIServiceProvider.Empty,
) as AIServiceProvider[];

export type SettingsTabValue = (typeof SETTINGS_TAB_VALUES)[number];

function isSettingsTabValue(value: string): value is SettingsTabValue {
  return SETTINGS_TAB_VALUES.includes(value as SettingsTabValue);
}

async function invalidateModelCaches() {
  await Promise.all([
    mutate((key) => Array.isArray(key) && key[0] === 'local-models'),
    mutate((key) => Array.isArray(key) && key[0] === 'models'),
  ]);
}

export function useSettingsPageController() {
  const navigate = useNavigate();
  const [searchParams, setSearchParams] = useSearchParams();
  const { value: globalSettings, update: updateGlobalSettings } = useSettings();
  const { t } = useTranslation('common');
  const {
    formState,
    dirtyState,
    update,
    updateServiceConfig,
    updateCustomProviders,
    updateAdvanced,
    updateDisplay,
    updateSystem,
    updateExperimental,
    reset,
    save,
    isDirty,
  } = useSettingsForm();

  // UI size applies and persists immediately; it never waits for Save.
  const handleUiScaleChange = useCallback(
    (uiScale: number) => {
      void applyUiScale(uiScale);
      void updateGlobalSettings({
        display: { ...globalSettings.display, uiScale },
      });
    },
    [globalSettings.display, updateGlobalSettings],
  );

  const [isDeleting, setIsDeleting] = useState(false);
  const [isResetting, setIsResetting] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [isDiscardDialogOpen, setIsDiscardDialogOpen] = useState(false);
  const [isLeaveDialogOpen, setIsLeaveDialogOpen] = useState(false);
  const isDirtyRef = useRef(isDirty);

  const activeTab = useMemo<SettingsTabValue>(() => {
    const tabParam = searchParams.get('tab');
    if (
      tabParam &&
      isSettingsTabValue(tabParam) &&
      (import.meta.env.DEV || tabParam !== 'dev')
    ) {
      return tabParam;
    }

    return 'general';
  }, [searchParams]);

  const networkSettingsChanged = useMemo(
    () => hasNetworkSettingsChanged(formState, globalSettings),
    [formState, globalSettings],
  );

  const restartRequiredSettingsChanged = useMemo(
    () => hasRestartRequiredSettingsChanged(formState, globalSettings),
    [formState, globalSettings],
  );

  const changedSectionCount = useMemo(
    () =>
      Object.entries(dirtyState).filter(
        ([tab, isChanged]) =>
          isChanged && (import.meta.env.DEV || tab !== 'dev'),
      ).length,
    [dirtyState],
  );

  const triggerAppRestart = useCallback(() => {
    if (import.meta.env.DEV) {
      window.location.reload();
      return;
    }

    restartApp().catch((error: unknown) => {
      logger.error('Failed to restart app', error);
      toast.error(
        t(
          'settings.system.networkRestartFailed',
          'Failed to restart the app. Please restart manually.',
        ),
      );
    });
  }, [t]);

  // Sync the ref in a layout effect, not a passive one: layout effects run
  // synchronously as part of the commit, before the browser can deliver any
  // other task — including the E2E control-plane reload event and the
  // beforeunload handler that consults this ref. With a passive effect the
  // ref lagged the dirty-state commit by one paint, and a navigation
  // starting inside that window (an E2E `reload:` fired right after the
  // save toast, or a user clicking "leave page" immediately after saving)
  // saw a stale `true`, raised the native confirm dialog, and — under
  // headless WebKitGTK — stalled the reload until the bridge ping timed
  // out (#3836 UI-snapshot wedge: no second document, ui/elements 504).
  useLayoutEffect(() => {
    isDirtyRef.current = isDirty;
  }, [isDirty]);

  useEffect(() => {
    const handleBeforeUnload = (event: BeforeUnloadEvent) => {
      if (!isDirtyRef.current) {
        return;
      }

      event.preventDefault();
      event.returnValue = '';
    };

    window.addEventListener('beforeunload', handleBeforeUnload);
    return () => {
      window.removeEventListener('beforeunload', handleBeforeUnload);
    };
  }, []);

  const handleFactoryReset = useCallback(async () => {
    setIsResetting(true);
    try {
      await backendFactoryReset();

      toast.success(
        t(
          'settings.factoryReset.success',
          'Factory reset complete. Restart required to fully apply changes.',
        ),
        {
          action: {
            label: t('common.restartNow', 'Restart now'),
            onClick: triggerAppRestart,
          },
        },
      );
    } catch (error) {
      logger.error('Failed to perform factory reset', error);
      toast.error(
        t(
          'settings.factoryReset.error',
          'Failed to perform factory reset. See logs for details.',
        ),
      );
    } finally {
      setIsResetting(false);
    }
  }, [t, triggerAppRestart]);

  const handleClearAllSessions = useCallback(async () => {
    setIsDeleting(true);
    try {
      await dbUtils.clearAllSessions();
      toast.success(
        t(
          'settings.dataReset.success',
          'All sessions have been deleted. Restart recommended.',
        ),
        {
          action: {
            label: t('common.restartNow', 'Restart now'),
            onClick: triggerAppRestart,
          },
        },
      );
    } catch (error) {
      logger.error('Failed to clear sessions', error);
      toast.error(t('settings.dataReset.error', 'Failed to clear sessions.'));
    } finally {
      setIsDeleting(false);
    }
  }, [t, triggerAppRestart]);

  const handleSave = useCallback(async (): Promise<boolean> => {
    if (!isDirty) {
      return true;
    }

    setIsSaving(true);
    try {
      if (formState.uiLanguage !== globalSettings.uiLanguage) {
        await i18n.changeLanguage(formState.uiLanguage);
      }

      await save();
      await invalidateModelCaches();

      if (restartRequiredSettingsChanged) {
        toast.success(
          t(
            'settings.savedRestartRequired',
            'Settings saved. Some settings are applied after restarting the app.',
          ),
          {
            action: {
              label: t('common.restartNow', 'Restart now'),
              onClick: triggerAppRestart,
            },
          },
        );
      } else {
        toast.success(t('settings.saved', 'Settings saved successfully'));
      }
      return true;
    } catch (error) {
      logger.error('Failed to save settings', error);
      toast.error(t('settings.saveFailed', 'Failed to save settings'));
      return false;
    } finally {
      setIsSaving(false);
    }
  }, [
    formState.uiLanguage,
    globalSettings.uiLanguage,
    isDirty,
    restartRequiredSettingsChanged,
    save,
    t,
    triggerAppRestart,
  ]);

  const handleDiscard = useCallback(() => {
    reset();
    setIsDiscardDialogOpen(false);
  }, [reset]);

  const handleClose = useCallback(() => {
    if (isDirty) {
      setIsLeaveDialogOpen(true);
      return;
    }

    navigate(-1);
  }, [isDirty, navigate]);

  const handleSaveAndLeave = useCallback(async () => {
    const didSave = await handleSave();
    if (!didSave) {
      return;
    }

    setIsLeaveDialogOpen(false);
    navigate(-1);
  }, [handleSave, navigate]);

  const handleDiscardAndLeave = useCallback(() => {
    reset();
    setIsLeaveDialogOpen(false);
    navigate(-1);
  }, [navigate, reset]);

  const handleTabChange = useCallback(
    (value: string) => {
      if (
        !isSettingsTabValue(value) ||
        (!import.meta.env.DEV && value === 'dev')
      ) {
        return;
      }

      setSearchParams(
        (prev) => {
          const next = new URLSearchParams(prev);
          next.set('tab', value);
          return next;
        },
        { replace: true },
      );
    },
    [setSearchParams],
  );

  const handlePendingChange = useCallback(
    (provider: AIServiceProvider, patch: Partial<ServiceConfig>) => {
      updateServiceConfig(provider, patch);
    },
    [updateServiceConfig],
  );

  const handlePreferredModelChange = useCallback(
    (model: string, provider: string) => {
      update('preferredModel', {
        provider,
        model,
      });
    },
    [update],
  );

  const handleFallbackModelChange = useCallback(
    (model: string, provider: string) => {
      // Keep provider selection even when model is temporarily empty (e.g. user
      // just switched to a custom OpenAI-compatible provider before models load).
      if (!provider) {
        update('fallbackModel', undefined);
        return;
      }
      update('fallbackModel', { provider, model });
    },
    [update],
  );

  const handleCustomProvidersChange = useCallback(
    (providers: CustomOpenAIProvider[]) => {
      updateCustomProviders(providers);
    },
    [updateCustomProviders],
  );

  const handleWindowSizeChange = useCallback(
    (value: number) => update('windowSize', value),
    [update],
  );
  const handleContextStrategyChange = useCallback(
    (strategy: ContextStrategy) => update('contextStrategy', strategy),
    [update],
  );
  const handleMaxInputContextChange = useCallback(
    (value: number) => update('maxInputContext', value),
    [update],
  );
  const handleToolCallGroupVisibleCountChange = useCallback(
    (count: number) => update('toolCallGroupVisibleCount', count),
    [update],
  );
  const handleLanguageChange = useCallback(
    (lang: string) => update('uiLanguage', lang),
    [update],
  );

  // Voice tab edits merge into the `voice` settings row (#3890).
  const handleVoiceSettingsChange = useCallback(
    (patch: Partial<VoiceSettings>) => {
      update('voice', { ...formState.voice, ...patch });
    },
    [formState.voice, update],
  );

  const systemSettingsProps = useMemo(
    () => ({
      localSystemSettings: formState.system,
      onChange: updateSystem,
      networkSettingsChanged,
    }),
    [formState.system, networkSettingsChanged, updateSystem],
  );

  const dangerZoneProps = useMemo(
    () => ({
      isDeleting,
      isResetting,
      onDelete: handleClearAllSessions,
      onReset: handleFactoryReset,
    }),
    [handleClearAllSessions, handleFactoryReset, isDeleting, isResetting],
  );

  const tabNavigationItems = useMemo(() => {
    const items: Array<{
      value: SettingsTabValue;
      label: string;
      isDirty: boolean;
      className?: string;
      icon?: LucideIcon;
    }> = [
      {
        value: 'general',
        label: t('settings.tabs.general', 'General'),
        isDirty: dirtyState.general,
      },
      {
        value: 'ai-models',
        label: t('settings.tabs.aiModels', 'AI & Models'),
        isDirty: dirtyState['ai-models'],
      },
      {
        value: 'chat-interface',
        label: t('settings.tabs.chatInterface', 'Chat Interface'),
        isDirty: dirtyState['chat-interface'],
      },
      {
        value: 'voice',
        label: t('settings.tabs.voice', 'Voice'),
        isDirty: dirtyState.voice,
        icon: Mic,
      },
      {
        value: 'system',
        label: t('settings.tabs.system', 'System'),
        isDirty: dirtyState.system,
      },
      {
        value: 'advanced',
        label: t('settings.tabs.advanced', 'Advanced'),
        isDirty: dirtyState.advanced,
      },
      {
        value: 'experimental',
        label: t('settings.tabs.experimental', 'Experimental'),
        isDirty: dirtyState.experimental,
      },
    ];

    if (import.meta.env.DEV) {
      items.push({
        value: 'dev',
        label: t('settings.tabs.dev', 'Dev'),
        isDirty: false,
        className: 'text-yellow-500',
      });
    }

    return items;
  }, [dirtyState, t]);

  return {
    activeTab,
    changedSectionCount,
    dangerZoneProps,
    formState,
    handleClose,
    handleContextStrategyChange,
    handleCustomProvidersChange,
    handleDiscard,
    handleDiscardAndLeave,
    handleFallbackModelChange,
    handleLanguageChange,
    handleMaxInputContextChange,
    handlePendingChange,
    handlePreferredModelChange,
    handleSave,
    handleSaveAndLeave,
    handleTabChange,
    handleToolCallGroupVisibleCountChange,
    handleUiScaleChange,
    handleVoiceSettingsChange,
    handleWindowSizeChange,
    isDeleting,
    isDirty,
    isDiscardDialogOpen,
    isLeaveDialogOpen,
    isSaving,
    restartRequiredSettingsChanged,
    setIsDiscardDialogOpen,
    setIsLeaveDialogOpen,
    systemSettingsProps,
    tabNavigationItems,
    updateAdvanced,
    updateDisplay,
    updateExperimental,
    update,
  };
}
