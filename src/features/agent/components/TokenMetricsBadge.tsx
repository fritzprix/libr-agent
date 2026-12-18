import { memo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import type { TokenUsage } from '@/lib/ai-service/types';
import type { PreflightTokenMetrics } from '@/models/agent-ipc';
import {
  calculateTokensPerSecond,
  isPositiveFiniteDuration,
} from '@/lib/ai-service/utils';
import { useSettings } from '@/context/SettingsContext';
import { Zap, Gauge as GaugeIcon } from 'lucide-react';
import LoadingSpinner from '@/components/ui/LoadingSpinner';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { cn, formatNumber } from '@/lib/utils';
import { formatTokenValue } from '@/features/settings/tabs/tokenSlider';
import { STATUS_BAR_PILL_CLASS } from './agent-chat-status-bar/statusBarChrome';
import {
  calculateCacheHitPercent,
  calculateContextGauge,
  TOKEN_HATCH,
} from './token-metrics';

/** Placeholder shown in a slot when its value is not known yet. */
const EMPTY_LABEL = '—';
/** Widest value the cache badge can show (calculateCacheHitPercent caps at
 * 100); the invisible sizer in the cache slot reserves this width. */
const CACHE_SIZER_VALUE = '100%';

interface TokenMetricsBadgeProps {
  usage: TokenUsage | null;
  preflight?: PreflightTokenMetrics | null;
  showSpeed?: boolean;
  className?: string;
  compact?: boolean;
  /** Awaiting compaction or compacting: dim the slots, show the spinner. */
  pending?: boolean;
  /** Compaction is actively running. */
  compacting?: boolean;
}

export const TokenMetricsBadge = memo(function TokenMetricsBadge({
  usage,
  preflight = null,
  showSpeed: showSpeedProp,
  className = '',
  compact: compactProp,
  pending = false,
  compacting = false,
}: TokenMetricsBadgeProps) {
  const { t } = useTranslation();
  const [tooltipOpen, setTooltipOpen] = useState(false);

  // Get display preferences from settings
  const { value: settings } = useSettings();
  const displaySettings = settings.display || {
    prefillDisplayFormat: 'time',
    showTokenSpeed: true,
    compactMetrics: false,
  };

  // Use settings or props (props take precedence for backward compatibility)
  const showSpeed = showSpeedProp ?? displaySettings.showTokenSpeed;
  const compact = compactProp ?? displaySettings.compactMetrics;
  const showInlineSpeed = compact ? showSpeedProp === true : showSpeed;

  const gauge = calculateContextGauge(preflight);
  // While compaction is pending the gauge keeps the last stable value and
  // must not turn amber (issue #3407, states table).
  const showWarning = Boolean(gauge?.isWarning) && !pending;

  // Calculate speed only from positive backend/provider evalDuration
  const evalDuration = usage?.details?.evalDuration;
  const tokensPerSec =
    usage &&
    isPositiveFiniteDuration(evalDuration) &&
    usage.completionTokens > 0
      ? calculateTokensPerSecond(usage, evalDuration)
      : null;

  const tpsFormatted = tokensPerSec ? tokensPerSec.toFixed(1) : null;

  const cachedTokens = usage
    ? (usage.cachedPromptTokens ??
      usage.details?.cacheReadInputTokens ??
      usage.details?.cachedContentTokenCount ??
      usage.details?.prompt_cache_hit_tokens ??
      0)
    : 0;

  // Show the cache slot value only when we have explicit cache metadata
  // (even if 0 during pre-calculation), otherwise the count is unknown.
  const isCacheActive = usage
    ? usage.cachedPromptTokens !== undefined ||
      usage.details?.cacheReadInputTokens !== undefined ||
      usage.details?.cachedContentTokenCount !== undefined ||
      usage.details?.prompt_cache_hit_tokens !== undefined
    : false;
  const cacheHitPercent = isCacheActive
    ? calculateCacheHitPercent(cachedTokens, usage?.promptTokens ?? 0)
    : 0;

  // Calculate prefill tokens per second prioritizing provider promptEvalDuration over TTFT
  const ttft = usage?.details?.timeToFirstToken;
  const promptEvalDuration = usage?.details?.promptEvalDuration;
  const prefillDurationMs = isPositiveFiniteDuration(promptEvalDuration)
    ? promptEvalDuration
    : isPositiveFiniteDuration(ttft)
      ? ttft
      : null;
  const prefillTPS =
    prefillDurationMs !== null && (usage?.promptTokens ?? 0) > 0
      ? ((usage?.promptTokens ?? 0) / (prefillDurationMs / 1000)).toFixed(1)
      : null;

  // Prefill timing text lives in the tooltip now (was the title of the
  // removed input number).
  let prefillText = '';
  if (
    displaySettings.prefillDisplayFormat === 'tokensPerSecond' &&
    prefillTPS
  ) {
    prefillText = t('agent.tokenMetrics.prefillTps', { value: prefillTPS });
  } else if (isPositiveFiniteDuration(promptEvalDuration)) {
    prefillText = t('agent.tokenMetrics.prefillMs', {
      value: promptEvalDuration.toFixed(0),
    });
  } else if (isPositiveFiniteDuration(ttft)) {
    prefillText = t('agent.tokenMetrics.ttftMs', { value: ttft.toFixed(0) });
  }

  const gaugeTitle = pending
    ? t('agent.contextGauge.tooltip.compacting')
    : gauge && preflight
      ? t('agent.contextGauge.tooltip.title', { percent: gauge.percent })
      : t('agent.contextGauge.tooltip.noData');

  const inputWidthPercent = (gauge?.inputRatio ?? 0) * 100;

  return (
    <Tooltip open={tooltipOpen} onOpenChange={setTooltipOpen}>
      <TooltipTrigger asChild>
        <button
          type="button"
          data-testid="metrics-badge"
          aria-busy={compacting || undefined}
          aria-label={gaugeTitle}
          aria-expanded={tooltipOpen}
          onFocus={(event) => {
            // #3574 G1.1: Radix's trigger opens the tooltip on focus when no
            // pointer is down (react-tooltip/dist/index.mjs:202-204). The old
            // non-focusable <div> never received focus, but this <button>
            // does (e2e bridge and real clicks focus it), so suppress the
            // auto-open: the badge opens on hover or explicit activation.
            event.preventDefault();
          }}
          onPointerDown={(event) => {
            // #3574 G1.1: Radix's trigger closes the tooltip on pointer-down
            // while open (react-tooltip/dist/index.mjs:196-200). Suppress it
            // so the click toggle below is not raced by a close one step
            // earlier in the same press.
            event.preventDefault();
          }}
          onClick={(event) => {
            // #3574 G1.1: Radix composes its own onClick (close) after this
            // handler (react-tooltip/dist/index.mjs:206); preventDefault
            // suppresses it so the toggle below is the only state change.
            event.preventDefault();
            setTooltipOpen((open) => !open);
          }}
          onKeyDown={(event) => {
            // #3574: jsdom does not implement the native button activation
            // behavior, and browsers would otherwise fire a synthesized click
            // after the keydown. Handle Enter/Space explicitly and cancel the
            // default so the tooltip toggles exactly once per key press.
            if (event.key === 'Enter' || event.key === ' ') {
              event.preventDefault();
              setTooltipOpen((open) => !open);
            }
          }}
          className={cn(
            STATUS_BAR_PILL_CLASS,
            'cursor-pointer font-mono tabular-nums text-muted-foreground',
            'focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
            className,
          )}
        >
          <div
            className={
              compact ? 'flex items-center gap-1.5' : 'flex items-center gap-2'
            }
          >
            {/* Context gauge bar: solid input plus hatched output reserve. */}
            <span
              data-testid="context-gauge-bar"
              className={cn(
                'relative h-1.5 w-24 shrink-0 overflow-hidden rounded-full bg-muted',
                pending && 'opacity-50',
              )}
            >
              <span
                data-testid="context-gauge-input"
                className={cn(
                  'absolute inset-y-0 left-0',
                  showWarning ? 'bg-warning' : 'bg-primary',
                )}
                style={{ width: `${inputWidthPercent}%` }}
              />
              <span
                data-testid="context-gauge-reserve"
                className="absolute inset-y-0 text-primary"
                style={{
                  left: `${inputWidthPercent}%`,
                  width: `${(gauge?.reserveRatio ?? 0) * 100}%`,
                  backgroundImage: TOKEN_HATCH,
                }}
              />
            </span>

            {/* Percent, or the compacting spinner while a value is pending. */}
            <span
              data-testid="context-gauge-percent"
              className={cn(
                'min-w-10 shrink-0 whitespace-nowrap text-right text-foreground',
                showWarning && 'text-warning',
              )}
            >
              {pending ? (
                <span className="inline-flex items-center gap-1">
                  <LoadingSpinner size="sm" />
                  {t('agent.contextGauge.compactingShort')}
                </span>
              ) : gauge ? (
                `${gauge.percent}%`
              ) : (
                EMPTY_LABEL
              )}
            </span>

            {/* Cache badge: hit rate only, exact count lives in the tooltip.
                Layout rule: an invisible sizer copy reserves the width of the
                widest possible label+value ("Cache 100%" in the active locale),
                so the slot width stays constant while values stream in (#3407,
                #3461) while the visible label keeps no dead space behind it
                (#3465 owner report). */}
            <span
              data-testid="context-gauge-cache"
              className={cn(
                'grid min-w-[5.5rem] shrink-0 whitespace-nowrap text-[11px] font-medium text-muted-foreground',
                pending && 'opacity-50',
              )}
            >
              <span
                data-testid="context-gauge-cache-sizer"
                aria-hidden="true"
                className="invisible col-start-1 row-start-1 flex items-center gap-0.5"
              >
                <Zap size={10} className="shrink-0" />
                {t('agent.contextGauge.cache', { value: CACHE_SIZER_VALUE })}
              </span>
              <span className="col-start-1 row-start-1 flex items-center gap-0.5">
                <Zap size={10} className="shrink-0" />
                {t('agent.contextGauge.cache', {
                  value: isCacheActive ? `${cacheHitPercent}%` : EMPTY_LABEL,
                })}
              </span>
            </span>

            {/* Speed. Compact mode shows it only when explicitly requested. */}
            {showInlineSpeed && (
              <span
                data-testid="context-gauge-speed"
                className={cn(
                  'flex min-w-20 shrink-0 whitespace-nowrap items-center gap-0.5 text-muted-foreground',
                  pending && 'opacity-50',
                )}
              >
                <GaugeIcon size={10} className="shrink-0 stroke-[3]" />
                {tpsFormatted ? `${tpsFormatted} t/s` : EMPTY_LABEL}
              </span>
            )}
          </div>
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom" align="end">
        <div className="flex flex-col gap-0.5">
          <div className="font-semibold">{gaugeTitle}</div>
          {gauge && preflight && (
            <>
              <div>
                {t('agent.contextGauge.tooltip.input', {
                  value: formatNumber(preflight.conservativePromptTokens),
                })}
              </div>
              <div>
                {t('agent.contextGauge.tooltip.reserve', {
                  value: formatTokenValue(
                    preflight.measuredOutputTokensReserve,
                  ),
                })}
              </div>
              <div>
                {t('agent.contextGauge.tooltip.window', {
                  value: formatTokenValue(preflight.safeInputTokenLimit),
                })}
              </div>
              <div>
                {t('agent.contextGauge.tooltip.cached', {
                  value: isCacheActive
                    ? `${formatNumber(cachedTokens)} (${cacheHitPercent}%)`
                    : EMPTY_LABEL,
                })}
              </div>
              <div>
                {t('agent.contextGauge.tooltip.lastReply', {
                  value:
                    usage && usage.completionTokens > 0
                      ? formatNumber(usage.completionTokens)
                      : EMPTY_LABEL,
                })}
              </div>
              {prefillText && <div>{prefillText}</div>}
              <div className="text-primary-foreground/90">
                {t('agent.contextGauge.tooltip.summaryAtFull')}
              </div>
              {gauge.isWarning && (
                <div className="text-primary-foreground/90">
                  {t('agent.contextGauge.tooltip.nearFull')}
                </div>
              )}
            </>
          )}
        </div>
      </TooltipContent>
    </Tooltip>
  );
});
