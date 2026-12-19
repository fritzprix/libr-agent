/**
 * Unified thinking effort presets exposed in settings.
 *
 * Provider-native mapping of these presets now lives in the Rust LLM executor.
 * This module keeps the shared frontend type, UI option list, and label keys.
 */

import type { ThinkingEffort } from '@/lib/generated/ThinkingEffort';

/** User-facing thinking effort preset stored in settings (generated from Rust). */
export type { ThinkingEffort };

export const THINKING_EFFORT_VALUES = [
  'off',
  'low',
  'medium',
  'high',
  'xhigh',
  'max',
  'auto',
] as const satisfies readonly ThinkingEffort[];

/** i18n keys for user-facing effort labels (settings + agent picker). */
export const THINKING_EFFORT_LABEL_KEYS: Record<ThinkingEffort, string> = {
  off: 'settings.aiModels.thinkingEffortOff',
  low: 'settings.aiModels.thinkingEffortLow',
  medium: 'settings.aiModels.thinkingEffortMedium',
  high: 'settings.aiModels.thinkingEffortHigh',
  xhigh: 'settings.aiModels.thinkingEffortXhigh',
  max: 'settings.aiModels.thinkingEffortMax',
  auto: 'settings.aiModels.thinkingEffortAuto',
};

/** English fallback labels used when a locale key is missing. */
export const THINKING_EFFORT_DEFAULT_LABELS: Record<ThinkingEffort, string> = {
  off: 'Off',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'XHigh',
  max: 'Max',
  auto: 'Auto',
};
