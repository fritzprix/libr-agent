import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { AgentSession } from '@/models/agent';
import type { AgentSessionMetadata } from '@/models/agent-ipc';
import {
  getWaitingForSlot,
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
} from '@/lib/waiting-slot';
import { resetAgentSessionListStartupCacheForTests } from '../agent-session-list/startup-cache';
import { useSessionListLoaders } from '../agent-session-list/useSessionListLoaders';

const safeInvokeMock = vi.hoisted(() => vi.fn());

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: safeInvokeMock,
}));

vi.mock('@/lib/backend/assistants', () => ({
  listAssistants: vi.fn(async () => []),
}));

vi.mock('../agent-session-list/pendingApprovals', () => ({
  fetchPendingApprovalCounts: vi.fn(async () => null),
  mergePendingApprovalCounts: (
    _frontend: Map<string, number>,
    backend: Map<string, number>,
  ) => backend,
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

function metadataItem(
  id: string,
  overrides: Partial<AgentSessionMetadata> = {},
): AgentSessionMetadata {
  return {
    id,
    name: `Session ${id}`,
    status: 'busy',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_000_000,
    executionMode: 'normal',
    ...overrides,
  } as AgentSessionMetadata;
}

function createStore() {
  return {
    setSessions: vi.fn(),
    setNotificationSessions: vi.fn(),
    sessionsRef: { current: [] as AgentSession[] },
    notificationSessionsRef: { current: [] as AgentSession[] },
    sessionListMutationVersionRef: { current: 0 },
  };
}

describe('useSessionListLoaders waiting-for-slot flag (#3435)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    resetWaitingForSlotRegistry();
    resetAgentSessionListStartupCacheForTests();
    safeInvokeMock.mockImplementation((command: string) => {
      if (command === 'agent_list_sessions') {
        return Promise.resolve({
          items: [metadataItem('s-wait', { waitingForSlot: true })],
          nextCursor: undefined,
        });
      }
      if (command === 'agent_list_attention_sessions') {
        return Promise.resolve([]);
      }
      return Promise.resolve(null);
    });
  });

  it('a fresh list load records the flag and keeps the stored status busy', async () => {
    const store = createStore();
    const { result } = renderHook(() => useSessionListLoaders(store));

    await act(async () => {
      await result.current.loadSessions(true);
    });

    expect(getWaitingForSlot('s-wait')).toBe(true);
    const stored = store.setSessions.mock.calls[0][0] as AgentSession[];
    expect(stored[0]).toMatchObject({ id: 's-wait', status: 'busy' });
    // The flag lives only in the registry; the stored model stays untouched.
    expect('waitingForSlot' in stored[0]).toBe(false);
  });

  it('a stale startup-cache replay never resurrects an ended wait', async () => {
    const store = createStore();
    const { result } = renderHook(() => useSessionListLoaders(store));

    // First (network) load: the session is waiting.
    await act(async () => {
      await result.current.loadSessions(true);
    });
    expect(getWaitingForSlot('s-wait')).toBe(true);

    // The wait ends and the flag clears...
    setWaitingForSlot('s-wait', false);

    // ...then a cache replay serves the same stale payload. It must not
    // write the registry.
    await act(async () => {
      await result.current.loadSessions(false);
    });

    expect(store.setSessions).toHaveBeenCalledTimes(2);
    expect(getWaitingForSlot('s-wait')).toBe(false);
  });
});