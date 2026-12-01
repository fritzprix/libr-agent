import { describe, expect, it, vi } from 'vitest';
import { estimateContextWindowForModel } from '../model-capability-rules';
import { AIServiceProvider } from '../types';

vi.mock('../../logger', () => ({
  getLogger: () => ({
    debug: vi.fn(),
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

interface CapabilityCase {
  provider: AIServiceProvider | string;
  modelName: string;
  contextWindow: number;
}

// Table of known models pinned to the exact capability output of the
// previous factory-delegated implementation (regression guard for the
// static lookup refactor, #3092).
const CAPABILITY_TABLE: CapabilityCase[] = [
  // OpenAI
  { provider: AIServiceProvider.OpenAI, modelName: 'gpt-4o', contextWindow: 128000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'gpt-4o-2024-08-06', contextWindow: 128000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'gpt-4.1', contextWindow: 1000000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'gpt-4.1-mini', contextWindow: 1000000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'gpt-3.5-turbo', contextWindow: 8192 },
  { provider: AIServiceProvider.OpenAI, modelName: 'o1', contextWindow: 8192 },
  { provider: AIServiceProvider.OpenAI, modelName: 'o3-mini', contextWindow: 200000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'o4-mini', contextWindow: 200000 },
  { provider: AIServiceProvider.OpenAI, modelName: 'orca-mini', contextWindow: 8192 },
  // Anthropic
  { provider: AIServiceProvider.Anthropic, modelName: 'claude-3-5-sonnet-20240620', contextWindow: 200000 },
  { provider: AIServiceProvider.Anthropic, modelName: 'claude-opus-4-1', contextWindow: 100000 },
  { provider: AIServiceProvider.Anthropic, modelName: 'claude-2', contextWindow: 100000 },
  // Gemini
  { provider: AIServiceProvider.Gemini, modelName: 'gemini-1.5-pro', contextWindow: 2000000 },
  { provider: AIServiceProvider.Gemini, modelName: 'gemini-1.5-flash', contextWindow: 1000000 },
  { provider: AIServiceProvider.Gemini, modelName: 'gemini-2.0-flash', contextWindow: 1000000 },
  { provider: AIServiceProvider.Gemini, modelName: 'gemini-2.5-pro', contextWindow: 1000000 },
  { provider: AIServiceProvider.Gemini, modelName: 'gemini-1.0-pro', contextWindow: 1000000 },
  // Groq
  { provider: AIServiceProvider.Groq, modelName: 'llama3-8b-8192', contextWindow: 32768 },
  { provider: AIServiceProvider.Groq, modelName: 'llama-3.1-70b-versatile', contextWindow: 128000 },
  { provider: AIServiceProvider.Groq, modelName: 'llama-3.1-8b-instant', contextWindow: 128000 },
  { provider: AIServiceProvider.Groq, modelName: 'mixtral-8x7b-32768', contextWindow: 32768 },
  { provider: AIServiceProvider.Groq, modelName: 'gemma2-9b-it', contextWindow: 32768 },
  // Ollama
  { provider: AIServiceProvider.Ollama, modelName: 'llama3.1:8b', contextWindow: 32768 },
  { provider: AIServiceProvider.Ollama, modelName: 'llama-3.1:8b', contextWindow: 128000 },
  { provider: AIServiceProvider.Ollama, modelName: 'llama3.2:3b', contextWindow: 32768 },
  { provider: AIServiceProvider.Ollama, modelName: 'qwen2.5:7b', contextWindow: 32768 },
  { provider: AIServiceProvider.Ollama, modelName: 'deepseek-r1:8b', contextWindow: 32768 },
  { provider: AIServiceProvider.Ollama, modelName: 'phi3:latest', contextWindow: 32768 },
  // Cerebras
  { provider: AIServiceProvider.Cerebras, modelName: 'llama3.1-8b', contextWindow: 131072 },
  { provider: AIServiceProvider.Cerebras, modelName: 'llama3.1-70b', contextWindow: 131072 },
  { provider: AIServiceProvider.Cerebras, modelName: 'llama3.1-400b', contextWindow: 8192 },
  { provider: AIServiceProvider.Cerebras, modelName: 'gpt-oss-120b', contextWindow: 8192 },
  // Fireworks
  { provider: AIServiceProvider.Fireworks, modelName: 'accounts/fireworks/models/llama-v3p1-405b', contextWindow: 128000 },
  { provider: AIServiceProvider.Fireworks, modelName: 'qwen2.5-32b-instruct', contextWindow: 32768 },
  { provider: AIServiceProvider.Fireworks, modelName: 'gemma2-9b-it', contextWindow: 128000 },
  // OpenRouter
  { provider: AIServiceProvider.OpenRouter, modelName: 'meta-llama/llama-3.1-70b-instruct', contextWindow: 128000 },
  { provider: AIServiceProvider.OpenRouter, modelName: 'anything', contextWindow: 128000 },
  // Custom OpenAI-compatible endpoints use the OpenAI ruleset.
  { provider: 'custom:local-llm', modelName: 'gpt-4o-mini', contextWindow: 128000 },
  { provider: 'custom:local-llm', modelName: 'Meta-Llama-3.1-8B-Instruct', contextWindow: 8192 },
  // Empty / unknown providers have no capabilities.
  { provider: AIServiceProvider.Empty, modelName: 'gpt-4o', contextWindow: 0 },
  { provider: 'totally-unknown-provider', modelName: 'gpt-4o', contextWindow: 0 },
];

describe('model-capabilities', () => {
  it.each(CAPABILITY_TABLE)(
    'estimateContextWindowForModel for $provider + $modelName',
    ({ provider, modelName, contextWindow }) => {
      expect(estimateContextWindowForModel(provider, modelName)).toBe(
        contextWindow,
      );
    },
  );
});
