import type { AgentSession } from '@/models/agent';

/**
 * Shared builders for the five `useSessionHistorySearch` suites (#3685 split,
 * gatekeeper G1.1 on #3712). Both are plain object builders with no mock
 * dependency, so they live here once instead of being copied into every suite.
 * The `vi.mock` blocks stay per suite: cross-file `vi.mock` registration does
 * not apply in this vitest setup.
 */

export function makeSession(
  id: string,
  name: string,
  updatedAtMs: number,
): AgentSession {
  return {
    id,
    name,
    status: 'idle',
    model: 'gpt',
    provider: 'openai',
    createdAt: new Date(updatedAtMs),
    updatedAt: new Date(updatedAtMs),
    isBookmarked: false,
    executionMode: 'normal',
    workspaceIsolation: 'host',
  };
}

export function makeMetadata(
  id: string,
  name: string,
  updatedAt: number,
): Record<string, unknown> {
  return {
    id,
    name,
    status: 'idle',
    model: 'gpt',
    provider: 'openai',
    createdAt: updatedAt,
    updatedAt,
    isBookmarked: false,
    executionMode: 'normal',
    workspaceIsolation: 'host',
  };
}
