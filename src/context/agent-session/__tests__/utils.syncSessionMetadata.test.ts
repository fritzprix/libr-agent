import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentSession } from '@/models/agent';
import type { AgentSessionMetadata } from '@/models/agent-ipc';
import { syncSessionMetadataFromBackend } from '../utils';

const mocks = vi.hoisted(() => ({
  getAgentSessionMetadata: vi.fn(),
}));

vi.mock('@/lib/backend/agent-commands', () => ({
  getAgentSessionMetadata: mocks.getAgentSessionMetadata,
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

function metadata(
  overrides: Partial<AgentSessionMetadata> = {},
): AgentSessionMetadata {
  return {
    id: 'session-1',
    name: 'Session',
    status: 'idle',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: 1_000,
    executionMode: 'normal',
    workspaceIsolation: 'host',
    ...overrides,
  };
}

function session(): AgentSession {
  return {
    id: 'session-1',
    name: 'Session',
    status: 'idle',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: new Date(1_000),
    executionMode: 'normal',
    toolConfigOverride: null,
    toolOverrideActive: false,
  };
}

function makeSetters(previous: AgentSession) {
  let current = previous;
  return {
    applyExecutionMode: vi.fn(),
    setSession: vi.fn(
      (updater: (prev: AgentSession | null) => AgentSession | null) => {
        current = updater(current) ?? current;
      },
    ),
    read: () => current,
  };
}

describe('syncSessionMetadataFromBackend tool override sync (#3522)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('turns the override indicator on when the backend reports an override', async () => {
    mocks.getAgentSessionMetadata.mockResolvedValue(
      metadata({ toolConfigOverride: { builtinServices: ['planning'] } }),
    );
    const setters = makeSetters(session());

    await syncSessionMetadataFromBackend(
      'session-1',
      setters as unknown as Parameters<typeof syncSessionMetadataFromBackend>[1],
    );

    expect(setters.read().toolOverrideActive).toBe(true);
    expect(setters.read().toolConfigOverride).toEqual({
      builtinServices: ['planning'],
    });
  });

  it('turns the indicator off when the override was cleared', async () => {
    mocks.getAgentSessionMetadata.mockResolvedValue(
      metadata({ toolConfigOverride: null }),
    );
    const setters = makeSetters({
      ...session(),
      toolConfigOverride: { builtinServices: ['planning'] },
      toolOverrideActive: true,
    });

    await syncSessionMetadataFromBackend(
      'session-1',
      setters as unknown as Parameters<typeof syncSessionMetadataFromBackend>[1],
    );

    expect(setters.read().toolOverrideActive).toBe(false);
    expect(setters.read().toolConfigOverride).toBeNull();
  });

  it('keeps the whitelist behaviour for name and status', async () => {
    mocks.getAgentSessionMetadata.mockResolvedValue(
      metadata({ name: 'Renamed', status: 'busy' }),
    );
    const setters = makeSetters(session());

    await syncSessionMetadataFromBackend(
      'session-1',
      setters as unknown as Parameters<typeof syncSessionMetadataFromBackend>[1],
    );

    expect(setters.read().name).toBe('Renamed');
    expect(setters.read().status).toBe('busy');
  });
});
