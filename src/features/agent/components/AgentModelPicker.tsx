import { FC, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import React from 'react';
import { AlertCircle, RefreshCw } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';

import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import {
  Select,
  SelectContent,
  SelectGroup,
  SelectItem,
  SelectLabel,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { setLastSelectedModel } from '@/lib/ai-service/last-selected-model-storage';
import {
  decodeModelChoice,
  encodeModelChoice,
} from '@/lib/ai-service/model-choice-encoding';
import {
  THINKING_EFFORT_DEFAULT_LABELS,
  THINKING_EFFORT_LABEL_KEYS,
  type ThinkingEffort,
} from '@/lib/ai-service/thinking-effort-mapping';
import type {
  CustomOpenAIProvider,
  ServiceConfig,
} from '@/lib/services/settings-service';
import { cn, formatNumber } from '@/lib/utils';
import { STATUS_BAR_PILL_CLASS } from '@/features/agent/components/agent-chat-status-bar/statusBarChrome';
import { useSettings } from '@/hooks/use-settings';
import { ThinkingEffortControl } from '@/features/settings/components/ThinkingEffortControl';
import { useGroupedAgentModels } from '../hooks/useGroupedAgentModels';

interface AgentModelPickerProps {
  currentModel?: string;
  currentProvider?: string;
  className?: string;
  disabled?: boolean;
  onConfigUpdate?: (model: string, provider: string) => void;
  thinkingEffort?: ThinkingEffort;
  onThinkingEffortChange?: (effort: ThinkingEffort) => void;
  showThinkingEffort?: boolean;
  /**
   * Optional override for custom providers (e.g. settings form draft).
   * Falls back to persisted settings when omitted.
   */
  customProviders?: CustomOpenAIProvider[];
  /**
   * Optional override for service configs (e.g. settings form draft).
   */
  serviceConfigs?: Record<string, ServiceConfig>;
  /**
   * When true, disables rendering the configure shortcut button even if no providers are configured.
   * Useful when rendered inside settings pages.
   */
  disableConfigureAction?: boolean;
  /**
   * Increment to ask the picker to open its list. The list opens only when
   * the value changes above 0 during the component's lifetime; mounting with
   * a value above 0 leaves it closed. Ignored when `disabled`, and when no
   * providers are configured the component renders no `Select` at all.
   */
  openRequest?: number;
}

const AgentModelPickerComponent: FC<AgentModelPickerProps> = ({
  currentModel = '',
  currentProvider = '',
  className,
  disabled = false,
  onConfigUpdate,
  thinkingEffort,
  onThinkingEffortChange,
  showThinkingEffort = false,
  customProviders: customProvidersProp,
  serviceConfigs: serviceConfigsProp,
  disableConfigureAction = false,
  openRequest,
}) => {
  const { t } = useTranslation('common');
  const navigate = useNavigate();
  const {
    value: {
      advanced,
      temperature,
      temperatureOverrideEnabled,
      contextStrategy,
      maxInputContext,
    },
  } = useSettings();

  const effectiveThinkingEffort = thinkingEffort ?? advanced.thinkingEffort;

  const {
    groupedModels,
    hasConfiguredProviders,
    isRefreshing,
    refreshModels,
    canRefresh,
    refreshBlockedReason,
    getModelInfo,
  } = useGroupedAgentModels({
    customProviders: customProvidersProp,
    serviceConfigs: serviceConfigsProp,
    currentProvider,
  });

  const selectedModelChoice = useMemo(() => {
    if (!currentProvider || !currentModel) {
      return undefined;
    }
    return encodeModelChoice(currentProvider, currentModel);
  }, [currentModel, currentProvider]);

  const selectedModelInfo = useMemo(() => {
    if (!currentProvider || !currentModel) {
      return undefined;
    }
    return getModelInfo(currentProvider, currentModel);
  }, [currentModel, currentProvider, getModelInfo]);

  const selectedProviderLabel = useMemo(() => {
    const group = groupedModels.find(
      (entry) => entry.providerId === currentProvider,
    );
    return group?.label ?? currentProvider;
  }, [currentProvider, groupedModels]);

  const triggerLabel = useMemo(() => {
    if (!currentProvider || !currentModel) {
      return undefined;
    }

    const modelName = selectedModelInfo?.name ?? currentModel;
    return `${selectedProviderLabel} · ${modelName}`;
  }, [
    currentModel,
    currentProvider,
    selectedModelInfo?.name,
    selectedProviderLabel,
  ]);

  const showRefreshButton =
    Boolean(currentProvider) &&
    (canRefresh ||
      refreshBlockedReason === 'missing-api-key' ||
      refreshBlockedReason === 'missing-base-url');

  const refreshButtonLabel = useMemo(() => {
    if (canRefresh) {
      return t('agent.modelPicker.refreshModels');
    }

    if (refreshBlockedReason === 'missing-api-key') {
      return t('agent.modelPicker.refreshRequiresApiKey', {
        defaultValue: 'Add an API key to enable model refresh',
      });
    }

    if (refreshBlockedReason === 'missing-base-url') {
      return t('agent.modelPicker.refreshRequiresBaseUrl', {
        defaultValue: 'Add a base URL to enable model refresh',
      });
    }

    return '';
  }, [canRefresh, refreshBlockedReason, t]);

  const handleModelChoiceChange = useCallback(
    (value: string) => {
      if (!value) {
        return;
      }

      const decoded = decodeModelChoice(value);
      if (!decoded) {
        return;
      }

      setLastSelectedModel(decoded.provider, decoded.model);
      onConfigUpdate?.(decoded.model, decoded.provider);
    },
    [onConfigUpdate],
  );

  const isConfigurationContext =
    disableConfigureAction ||
    customProvidersProp !== undefined ||
    serviceConfigsProp !== undefined;

  const handleConfigureClick = useCallback(() => {
    navigate('/settings?tab=ai-models');
  }, [navigate]);

  const handleConfigureKeyDown = useCallback(
    (e: React.KeyboardEvent<HTMLButtonElement>) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        navigate('/settings?tab=ai-models');
      }
    },
    [navigate],
  );

  // Keep the Select open state here so any component can ask the picker to
  // open by bumping `openRequest`. The ref remembers the last value seen:
  // the list opens only when `openRequest` changes above 0, so a mount or
  // remount with a value above 0 does not open it.
  const [selectOpen, setSelectOpen] = useState(false);
  const lastOpenRequestRef = useRef<number>(openRequest ?? 0);

  useEffect(() => {
    if (openRequest === undefined) {
      return;
    }
    if (openRequest > 0 && openRequest !== lastOpenRequestRef.current) {
      lastOpenRequestRef.current = openRequest;
      if (!disabled) {
        setSelectOpen(true);
      }
    }
  }, [openRequest, disabled]);

  if (!hasConfiguredProviders && !isConfigurationContext) {
    return (
      <button
        type="button"
        tabIndex={disabled ? -1 : 0}
        disabled={disabled}
        onClick={handleConfigureClick}
        onKeyDown={handleConfigureKeyDown}
        className={cn(
          'inline-flex items-center gap-1.5 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1 text-xs font-medium text-amber-600 transition-colors hover:bg-amber-500/20 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-amber-500/50 dark:border-amber-400/30 dark:bg-amber-400/10 dark:text-amber-400 dark:hover:bg-amber-400/20',
          disabled && 'pointer-events-none opacity-50',
          className,
        )}
      >
        <AlertCircle className="h-3.5 w-3.5 shrink-0 text-amber-500 dark:text-amber-400" />
        <span>
          {t('agent.modelPicker.configureRequired', {
            defaultValue: 'Configure AI Model',
          })}
        </span>
      </button>
    );
  }

  return (
    <div
      className={cn(
        STATUS_BAR_PILL_CLASS,
        'font-mono',
        // #3543: no `pointer-events-none` here — the child Select,
        // ThinkingEffortControl, and refresh button each handle `disabled`
        // individually, and the disabled model trigger's tooltip wrapper
        // must stay hoverable and focusable.
        disabled && 'opacity-50',
        className,
      )}
    >
      <div className="h-2 w-2 shrink-0 rounded-full bg-muted-foreground/50" />

      <Select
        value={selectedModelChoice}
        onValueChange={handleModelChoiceChange}
        open={selectOpen}
        onOpenChange={setSelectOpen}
        disabled={disabled || !hasConfiguredProviders}
      >
        {triggerLabel && disabled ? (
          // #3543: the model-config tooltip exists only while the picker is
          // disabled (workflow busy). A disabled native button swallows
          // pointer events, so the trigger is wrapped in a focusable span —
          // the same pattern as the refresh button below — so hover and
          // keyboard focus reliably open the tooltip.
          <Tooltip open={selectOpen ? false : undefined}>
            <TooltipTrigger asChild>
              <span
                tabIndex={0}
                className="inline-flex min-w-0 flex-1 rounded focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none sm:w-[11.5rem] sm:flex-none"
              >
                <SelectTrigger
                  data-testid="agent-model-picker-trigger"
                  className="h-6 min-w-0 flex-1 border-none bg-transparent px-1 text-xs shadow-none gap-1 focus:ring-0 sm:w-[11.5rem] sm:flex-none [&>span]:truncate pointer-events-none"
                >
                  <span className="truncate">{triggerLabel}</span>
                </SelectTrigger>
              </span>
            </TooltipTrigger>
            <TooltipContent side="bottom" className="max-w-xs space-y-1 p-2.5">
              <p className="font-semibold leading-tight">{triggerLabel}</p>
              {selectedModelInfo != null &&
                selectedModelInfo.name !== currentModel && (
                  <p className="opacity-70 text-xs">ID: {currentModel}</p>
                )}
              <div className="mt-1 space-y-0.5 border-t border-primary-foreground/20 pt-1 text-xs">
                <p>
                  {t('agent.modelPicker.tooltip.maxInputContext')}:{' '}
                  {formatNumber(maxInputContext)}
                  {selectedModelInfo?.contextWindow != null &&
                    selectedModelInfo.contextWindow > 0 && (
                      <>
                        {' '}
                        (
                        {t('agent.modelPicker.tooltip.nativeContext', {
                          tokens: formatNumber(selectedModelInfo.contextWindow),
                        })}
                        )
                      </>
                    )}
                </p>
                <p>
                  {t('agent.modelPicker.tooltip.maxOutputTokens')}:{' '}
                  {formatNumber(advanced.defaultMaxOutputTokens)}
                </p>
                <p>
                  {t('agent.modelPicker.tooltip.temperature')}:{' '}
                  {temperatureOverrideEnabled
                    ? temperature
                    : t('agent.modelPicker.tooltip.temperatureDefault')}
                </p>
                <p>
                  {t('agent.modelPicker.tooltip.thinkingEffort')}:{' '}
                  {t(
                    THINKING_EFFORT_LABEL_KEYS[effectiveThinkingEffort],
                    THINKING_EFFORT_DEFAULT_LABELS[effectiveThinkingEffort],
                  )}
                </p>
                <p>
                  {t('agent.modelPicker.tooltip.contextStrategy')}:{' '}
                  {contextStrategy === 'compact'
                    ? t('agent.modelPicker.tooltip.contextStrategyCompact')
                    : t('agent.modelPicker.tooltip.contextStrategyWindow')}
                </p>
              </div>
            </TooltipContent>
          </Tooltip>
        ) : triggerLabel ? (
          // #3543: an enabled picker is opened directly, so it renders no
          // tooltip — the trigger stands alone.
          <SelectTrigger
            data-testid="agent-model-picker-trigger"
            className="h-6 min-w-0 flex-1 border-none bg-transparent px-1 text-xs shadow-none gap-1 focus:ring-0 sm:w-[11.5rem] sm:flex-none [&>span]:truncate"
          >
            <span className="truncate">{triggerLabel}</span>
          </SelectTrigger>
        ) : (
          <SelectTrigger className="h-6 min-w-0 flex-1 border-none bg-transparent px-1 text-xs shadow-none gap-1 focus:ring-0 sm:w-[11.5rem] sm:flex-none [&>span]:truncate">
            <SelectValue
              placeholder={
                hasConfiguredProviders
                  ? isRefreshing
                    ? t('agent.modelPicker.loading')
                    : t('agent.modelPicker.model')
                  : t('agent.modelPicker.noProvidersConfigured', {
                      defaultValue: 'Configure a provider in Settings',
                    })
              }
            />
          </SelectTrigger>
        )}
        <SelectContent className="max-h-[300px]">
          {groupedModels.map((group) => {
            const modelEntries = Object.entries(group.models);
            if (modelEntries.length === 0) {
              return null;
            }

            return (
              <SelectGroup key={group.providerId}>
                <SelectLabel>{group.label}</SelectLabel>
                {modelEntries.map(([modelId, modelInfo]) => (
                  <SelectItem
                    key={encodeModelChoice(group.providerId, modelId)}
                    value={encodeModelChoice(group.providerId, modelId)}
                  >
                    {modelInfo.name}
                  </SelectItem>
                ))}
              </SelectGroup>
            );
          })}
        </SelectContent>
      </Select>

      {showThinkingEffort && onThinkingEffortChange ? (
        <>
          <span className="text-muted-foreground/50">·</span>
          <ThinkingEffortControl
            thinkingEffort={effectiveThinkingEffort}
            onThinkingEffortChange={onThinkingEffortChange}
            disabled={disabled}
            compact
            showTooltip
          />
        </>
      ) : null}

      {showRefreshButton && (
        <Tooltip>
          <TooltipTrigger asChild>
            <span
              tabIndex={disabled || isRefreshing || !canRefresh ? 0 : undefined}
              className={cn(
                'inline-block rounded focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                (disabled || isRefreshing || !canRefresh) &&
                  'cursor-not-allowed opacity-50',
              )}
              aria-label={
                disabled || isRefreshing || !canRefresh
                  ? refreshButtonLabel
                  : undefined
              }
              aria-disabled={
                disabled || isRefreshing || !canRefresh ? true : undefined
              }
              role={
                disabled || isRefreshing || !canRefresh ? 'button' : undefined
              }
            >
              <button
                type="button"
                onClick={() => refreshModels()}
                disabled={disabled || isRefreshing || !canRefresh}
                className={cn(
                  'rounded p-1 text-muted-foreground transition-colors hover:bg-primary/10 hover:text-primary focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                  (disabled || isRefreshing || !canRefresh) &&
                    'pointer-events-none',
                )}
                aria-label={
                  disabled || isRefreshing || !canRefresh
                    ? undefined
                    : refreshButtonLabel
                }
                aria-hidden={
                  disabled || isRefreshing || !canRefresh ? true : undefined
                }
              >
                <RefreshCw
                  className={`h-3 w-3 ${isRefreshing ? 'animate-spin' : ''}`}
                />
              </button>
            </span>
          </TooltipTrigger>
          <TooltipContent>{refreshButtonLabel}</TooltipContent>
        </Tooltip>
      )}
    </div>
  );
};

export const AgentModelPicker = React.memo(
  AgentModelPickerComponent,
  (prev, next) => {
    return (
      prev.currentModel === next.currentModel &&
      prev.currentProvider === next.currentProvider &&
      prev.className === next.className &&
      prev.disabled === next.disabled &&
      prev.onConfigUpdate === next.onConfigUpdate &&
      prev.thinkingEffort === next.thinkingEffort &&
      prev.onThinkingEffortChange === next.onThinkingEffortChange &&
      prev.showThinkingEffort === next.showThinkingEffort &&
      prev.customProviders === next.customProviders &&
      prev.serviceConfigs === next.serviceConfigs &&
      prev.openRequest === next.openRequest
    );
  },
);
