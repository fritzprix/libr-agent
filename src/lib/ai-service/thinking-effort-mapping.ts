/**
 * Unified thinking effort presets exposed in settings.
 *
 * Provider-native mapping of these presets now lives in the Rust LLM executor.
 * This module keeps the shared frontend type + UI option list only.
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
