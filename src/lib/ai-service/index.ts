/**
 * @file Public exports for the AI service helpers module.
 * LLM streaming/completion runs in the Rust executor; this package keeps
 * shared types, provider config helpers, and model-list utilities.
 */

export type { AIServiceConfig } from './types';

export { AIServiceProvider, AIServiceError } from './types';

export {
  CUSTOM_PROVIDER_PREFIX,
  isCustomOpenAIProviderId,
  toCustomProviderId,
  parseCustomProviderId,
  createCustomOpenAIProvider,
  normalizeCustomOpenAIProvider,
  normalizeCustomOpenAIProviders,
  resolveProviderRuntimeConfig,
  resolveDefaultModelForProviderChange,
  listCustomProviderPickerOptions,
  findCustomOpenAIProvider,
  migrateLegacyOpenAICompatibleSettings,
} from './custom-providers';
export type { ResolvedProviderRuntimeConfig } from './custom-providers';
