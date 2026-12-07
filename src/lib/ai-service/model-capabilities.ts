import { AIServiceProvider } from './types';
import { getLogger } from '../logger';
import { getContextLengthViaOpenRouter } from './openrouter-metadata';
import { estimateContextWindowForModel } from './model-capability-rules';

const logger = getLogger('ModelCapabilities');

/**
 * Cache for model capabilities to avoid repeated API calls.
 * TTL: 24 hours
 */
interface CapabilityCache {
  thinking: boolean;
  tools: boolean;
  contextWindow: number;
  timestamp: number;
}

const CACHE_TTL = 24 * 60 * 60 * 1000; // 24 hours
const capabilityCache = new Map<string, CapabilityCache>();

function isCacheValid(cached: CapabilityCache): boolean {
  return Date.now() - cached.timestamp < CACHE_TTL;
}

function getCacheKey(provider: AIServiceProvider, modelName: string): string {
  return `${provider}:${modelName}`;
}

/**
 * Fetches thinking capability from Ollama's /api/show endpoint.
 */
async function fetchOllamaModelInfo(
  modelName: string,
  apiBase: string = 'http://localhost:11434',
): Promise<{ thinking: boolean; contextWindow?: number } | null> {
  try {
    const response = await fetch(`${apiBase}/api/show`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ name: modelName }),
    });

    if (!response.ok) {
      logger.warn(`Failed to fetch Ollama model info for ${modelName}`);
      return null;
    }

    const data = await response.json();

    const hasThinkingParam =
      data.modelfile?.toLowerCase().includes('think') ||
      data.template?.toLowerCase().includes('thinking') ||
      data.parameters?.think !== undefined;

    let contextWindow = data.parameters?.num_ctx;

    if (!contextWindow && data.model_info) {
      const contextEntry = Object.entries(data.model_info).find(([key]) =>
        key.endsWith('.context_length'),
      );
      contextWindow = contextEntry?.[1] as number | undefined;
    }

    return {
      thinking: hasThinkingParam,
      contextWindow,
    };
  } catch (error) {
    logger.error(`Error fetching Ollama model info for ${modelName}:`, error);
    return null;
  }
}

/**
 * Gets the context window size for a model using dynamic detection.
 */
export async function getContextWindow(
  modelName: string,
  provider: AIServiceProvider,
  options?: { apiBase?: string; skipCache?: boolean },
): Promise<number> {
  if (!modelName) return 32768;

  if (!options?.skipCache) {
    const cacheKey = getCacheKey(provider, modelName);
    const cached = capabilityCache.get(cacheKey);
    if (cached && isCacheValid(cached)) return cached.contextWindow;
  }

  let contextWindow: number;

  if (provider !== AIServiceProvider.Ollama) {
    try {
      const contextLength = await getContextLengthViaOpenRouter(
        modelName,
        provider,
      );
      if (contextLength !== null) {
        contextWindow = contextLength;
        const cacheKey = getCacheKey(provider, modelName);
        const existing = capabilityCache.get(cacheKey);
        capabilityCache.set(cacheKey, {
          thinking: existing?.thinking ?? false,
          tools: existing?.tools ?? true,
          contextWindow,
          timestamp: Date.now(),
        });
        return contextWindow;
      }
    } catch (error) {
      logger.warn(`OpenRouter metadata fetch failed for ${modelName}`, error);
    }
  }

  if (provider === AIServiceProvider.Ollama) {
    const modelInfo = await fetchOllamaModelInfo(modelName, options?.apiBase);
    if (modelInfo !== null && modelInfo.contextWindow) {
      contextWindow = modelInfo.contextWindow;
      const cacheKey = getCacheKey(provider, modelName);
      const existing = capabilityCache.get(cacheKey);
      capabilityCache.set(cacheKey, {
        thinking: existing?.thinking ?? modelInfo.thinking,
        tools: existing?.tools ?? true,
        contextWindow,
        timestamp: Date.now(),
      });
      return contextWindow;
    }
  }

  contextWindow = estimateContextWindowForModel(provider, modelName);

  const cacheKey = getCacheKey(provider, modelName);
  const existing = capabilityCache.get(cacheKey);
  capabilityCache.set(cacheKey, {
    thinking: existing?.thinking ?? false,
    tools: existing?.tools ?? true,
    contextWindow,
    timestamp: Date.now(),
  });

  return contextWindow;
}
