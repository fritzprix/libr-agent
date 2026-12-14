import type { TokenUsage } from '@/lib/ai-service/types';
import type { PreflightTokenMetrics } from '@/models/agent-ipc';

/** The header gauge turns amber at this percent and above. */
export const CONTEXT_GAUGE_WARNING_PERCENT = 90;

/**
 * Hatch pattern for the response/reserve segment, shared by the header gauge
 * (TokenMetricsBadge) and the Context Window card (ChatInterfaceTab): the
 * segment paints with currentColor, so a text-primary class tints it and it
 * follows the colour theme and light/dark mode.
 */
export const TOKEN_HATCH =
  'repeating-linear-gradient(45deg, currentColor 0, currentColor 2px, transparent 2px, transparent 5px)';

export interface ContextGaugeMetrics {
  /**
   * Displayed percent. `100` only when `totalBudgetTokens >=
   * safeInputTokenLimit` (the compaction gate trips). Below that it is
   * rounded and capped at 99, so the header never shows 100% while the
   * gate still passes the request.
   */
  percent: number;
  /** Share of the context window taken by the input, capped at 1. */
  inputRatio: number;
  /** Share taken by the output reserve, capped so input + reserve never exceeds 1. */
  reserveRatio: number;
  /** `percent >= CONTEXT_GAUGE_WARNING_PERCENT`. */
  isWarning: boolean;
  /** `totalBudgetTokens >= safeInputTokenLimit`. */
  isFull: boolean;
}

/**
 * Pure gauge math for the session header. Uses the same condition as the
 * compaction gate (`totalBudgetTokens` vs `safeInputTokenLimit`) so the
 * header agrees with the backend. Returns `null` when there is no usable
 * preflight (no event yet, or a missing/zero limit).
 */
export function calculateContextGauge(
  preflight: PreflightTokenMetrics | null | undefined,
): ContextGaugeMetrics | null {
  if (!preflight) {
    return null;
  }

  const limit = preflight.safeInputTokenLimit;
  if (!Number.isFinite(limit) || limit <= 0) {
    return null;
  }

  const total = Math.max(preflight.totalBudgetTokens ?? 0, 0);
  const input = Math.max(preflight.conservativePromptTokens ?? 0, 0);
  const reserve = Math.max(preflight.measuredOutputTokensReserve ?? 0, 0);

  const isFull = total >= limit;
  const percent = isFull
    ? 100
    : Math.min(Math.round((total / limit) * 100), 99);
  const inputRatio = Math.min(input / limit, 1);
  const reserveRatio = Math.min(reserve / limit, Math.max(1 - inputRatio, 0));

  return {
    percent,
    inputRatio,
    reserveRatio,
    isWarning: percent >= CONTEXT_GAUGE_WARNING_PERCENT,
    isFull,
  };
}

export function calculateCacheHitPercent(
  cachedTokens: number,
  promptTokens: number,
): number {
  if (cachedTokens <= 0 || promptTokens <= 0) {
    return 0;
  }

  return Math.min(Math.round((cachedTokens / promptTokens) * 100), 100);
}

export function mergeDisplayTokenUsage(
  lastMetrics: TokenUsage | null,
  metrics: TokenUsage | null,
): TokenUsage | null {
  return metrics ?? lastMetrics;
}
