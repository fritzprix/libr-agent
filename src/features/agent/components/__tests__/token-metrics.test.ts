import { describe, expect, it } from 'vitest';

import type { TokenUsage } from '@/lib/ai-service/types';
import type { PreflightTokenMetrics } from '@/models/agent-ipc';

import {
  calculateCacheHitPercent,
  calculateContextGauge,
  mergeDisplayTokenUsage,
} from '../token-metrics';

function makePreflight(
  overrides: Partial<PreflightTokenMetrics> = {},
): PreflightTokenMetrics {
  return {
    conservativePromptTokens: 1104,
    promptAnchoredTotalTokens: 0,
    safeInputTokenLimit: 262144,
    measuredOutputTokensReserve: 65536,
    effectiveInputBudget: 0,
    totalBudgetTokens: 66640,
    systemPromptTokens: 0,
    toolsTokens: 0,
    selectedMessageCount: 0,
    compactSummaryInjected: false,
    ...overrides,
  };
}

describe('token-metrics helpers', () => {
  it('clamps cache hit percent to 100', () => {
    expect(calculateCacheHitPercent(24148, 8389)).toBe(100);
  });

  it('does not carry stale cached token fields or durations into a new turn', () => {
    const previous: TokenUsage = {
      promptTokens: 24148,
      completionTokens: 300,
      totalTokens: 24448,
      cachedPromptTokens: 24038,
      details: {
        cachedContentTokenCount: 24038,
        evalDuration: 1200,
        timeToFirstToken: 450,
        promptEvalDuration: 420,
        loadDuration: 100,
      },
    };

    const current: TokenUsage = {
      promptTokens: 8389,
      completionTokens: 24,
      totalTokens: 8413,
      details: {},
    };

    const merged = mergeDisplayTokenUsage(previous, current);

    expect(merged).not.toBeNull();
    expect(merged?.promptTokens).toBe(8389);
    expect(merged?.cachedPromptTokens).toBeUndefined();
    expect(merged?.details?.cachedContentTokenCount).toBeUndefined();
    expect(merged?.details?.evalDuration).toBeUndefined();
    expect(merged?.details?.timeToFirstToken).toBeUndefined();
    expect(merged?.details?.promptEvalDuration).toBeUndefined();
    expect(merged?.details?.loadDuration).toBeUndefined();
  });

  it('falls back to previous metrics when current metrics are null', () => {
    const previous: TokenUsage = {
      promptTokens: 120,
      completionTokens: 45,
      totalTokens: 165,
      details: {
        evalDuration: 321,
      },
    };

    expect(mergeDisplayTokenUsage(previous, null)).toEqual(previous);
  });
});

describe('calculateContextGauge', () => {
  it('matches the acceptance percentages for a 262144 window and 65536 reserve', () => {
    const cases = [
      { conservativePromptTokens: 1104, percent: 25 },
      { conservativePromptTokens: 120000, percent: 71 },
      { conservativePromptTokens: 188726, percent: 97 },
      { conservativePromptTokens: 31000, percent: 37 },
    ];

    for (const testCase of cases) {
      const gauge = calculateContextGauge(
        makePreflight({
          conservativePromptTokens: testCase.conservativePromptTokens,
          totalBudgetTokens: testCase.conservativePromptTokens + 65536,
        }),
      );
      expect(gauge?.percent).toBe(testCase.percent);
    }
  });

  it('shows 100 only when the total budget reaches or exceeds the limit', () => {
    const limit = 262144;

    const below = calculateContextGauge(
      makePreflight({ totalBudgetTokens: limit - 1 }),
    );
    expect(below?.percent).toBe(99);
    expect(below?.isFull).toBe(false);

    const at = calculateContextGauge(makePreflight({ totalBudgetTokens: limit }));
    expect(at?.percent).toBe(100);
    expect(at?.isFull).toBe(true);

    const over = calculateContextGauge(
      makePreflight({ totalBudgetTokens: limit + 50000 }),
    );
    expect(over?.percent).toBe(100);
    expect(over?.isFull).toBe(true);
  });

  it('never lets the bar segments overflow the 100% width', () => {
    const gauge = calculateContextGauge(
      makePreflight({
        conservativePromptTokens: 300000,
        measuredOutputTokensReserve: 65536,
        totalBudgetTokens: 365536,
      }),
    );

    expect(gauge).not.toBeNull();
    expect((gauge?.inputRatio ?? 0) + (gauge?.reserveRatio ?? 0)).toBeLessThanOrEqual(1);
    expect(gauge?.inputRatio).toBe(1);
    expect(gauge?.reserveRatio).toBe(0);
  });

  it('flags the warning state at 90 percent and not below', () => {
    const ninety = calculateContextGauge(
      makePreflight({
        safeInputTokenLimit: 1000,
        measuredOutputTokensReserve: 0,
        conservativePromptTokens: 900,
        totalBudgetTokens: 900,
      }),
    );
    expect(ninety?.percent).toBe(90);
    expect(ninety?.isWarning).toBe(true);

    const eightyNine = calculateContextGauge(
      makePreflight({
        safeInputTokenLimit: 1000,
        measuredOutputTokensReserve: 0,
        conservativePromptTokens: 890,
        totalBudgetTokens: 890,
      }),
    );
    expect(eightyNine?.percent).toBe(89);
    expect(eightyNine?.isWarning).toBe(false);
  });

  it('returns null without a usable preflight', () => {
    expect(calculateContextGauge(null)).toBeNull();
    expect(calculateContextGauge(undefined)).toBeNull();
    expect(
      calculateContextGauge(makePreflight({ safeInputTokenLimit: 0 })),
    ).toBeNull();
  });
});
