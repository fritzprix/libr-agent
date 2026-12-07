import { TokenUsage } from '../types';

export function isPositiveFiniteDuration(
  durationMs: number | undefined,
): durationMs is number {
  return (
    durationMs !== undefined && Number.isFinite(durationMs) && durationMs > 0
  );
}

export function calculateTokensPerSecond(
  usage: TokenUsage,
  durationMs: number,
): number {
  if (!isPositiveFiniteDuration(durationMs) || usage.completionTokens <= 0) {
    return 0;
  }
  return (usage.completionTokens / durationMs) * 1000;
}
