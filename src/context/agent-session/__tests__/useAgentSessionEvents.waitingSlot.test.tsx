import { renderHook, waitFor, act } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { listen } from '@tauri-apps/api/event';
import { openAgentSession } from '@/lib/backend/agent-commands';
import type { AgentOpenSessionResponse } from '@/models/agent-ipc';
import {
  getWaitingForSlot,
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
} from '@/lib/waiting-slot';
import {
  clearOpenSessionViewCache,
  putOpenSessionView,
} from '../openSessionViewCache';
import { useAgentSessionEvents } from '../useAgentSessionEvents';
import { useAgentSessionState } from '../useAgentSessionState';

vi.mock('react-router-dom', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(),
}));

vi.mock('@/lib/backend/agent-commands', () => ({
  openAgentSession: vi.fn(),
  getAgentSessionMetadata: vi.fn(),
}));

vi.mock('@/lib/backend/assistants', () => ({
  getAssistant: vi.fn(),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

const listenMock = vi.mocked(listen);
const openAgentSessionMock = vi.mocked(openAgentSession);

const SESSION_ID = 'session-waiting-slot-1';

function createOpenResponse(
  sessionId: string,
  waitingForSlot?: boolean,
): AgentOpenSessionResponse {
  const timestamp = Date.now();
  return {
    session: {
      id: sessionId,
      name: 'Session',
      status: 'busy',
      model: 'test-model',
      provider: 'test-provider',
      createdAt: timestamp,
      updatedAt: timestamp,
      executionMode: 'normal',
      workspaceIsolation: 'host',
    },
    messages: { items: [], hasMoreBefore: false, oldestCursor: null },
    pendingApprovals: [],
    waitingForSlot,
    runtimeState: {
      sequence: 1,
      phase: 'ready',
      proxy: { exists: true, mode: 'builtin_only', ready: true },
      initialization: { currentStep: 'done', result: 'success' },
      servers: [],
    },
  };
}

const persistViewedAt = vi.fn().mockResolvedValue(undefined);
const clearStreamingMessage = vi.fn();

function renderSessionEvents() {
  const actions = {
    persistViewedAt,
    clearStreamingMessage,
    onSessionGone: vi.fn(),
  };
  return renderHook(() => {
    const stateProps = useAgentSessionState();
    useAgentSessionEvents(SESSION_ID, stateProps, actions);
    return stateProps.state;
  });
}

describe('useAgentSessionEvents waiting-for-slot flag (#3435)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    clearOpenSessionViewCache();
    resetWaitingForSlotRegistry();
    listenMock.mockImplementation(async () => () => {});
  });

  it('records the flag from a fresh open response', async () => {
    openAgentSessionMock.mockResolvedValue(
      createOpenResponse(SESSION_ID, true),
    );
    renderSessionEvents();

    await waitFor(() => {
      expect(openAgentSessionMock).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(getWaitingForSlot(SESSION_ID)).toBe(true);
    });
  });

  it('never lets a warm cached view write or resurrect the flag', async () => {
    // The wait already ended: the live flag is clear, but the warm cache
    // still holds a stale `waitingForSlot: true` paint payload.
    putOpenSessionView(
      SESSION_ID,
      createOpenResponse(SESSION_ID, true),
    );

    let resolveOpen: ((response: AgentOpenSessionResponse) => void) | undefined;
    openAgentSessionMock.mockReturnValue(
      new Promise<AgentOpenSessionResponse>((resolve) => {
        resolveOpen = resolve;
      }),
    );

    const { result } = renderSessionEvents();

    // The cached warm view paints immediately...
    await waitFor(() => {
      expect(result.current.session).not.toBeNull();
    });
    // ...and a cache paint must never write the registry.
    expect(getWaitingForSlot(SESSION_ID)).toBe(false);

    // The fresh open resolves with the wait already over.
    await act(async () => {
      resolveOpen?.(createOpenResponse(SESSION_ID, false));
      await Promise.resolve();
    });
    await waitFor(() => {
      expect(openAgentSessionMock).toHaveBeenCalledTimes(1);
    });
    expect(getWaitingForSlot(SESSION_ID)).toBe(false);
  });

  it('clears a stale flag when the fresh open response says the wait ended', async () => {
    // A `waitingForSlot: true` event set the flag while the wait ran; the
    // fresh open response after the wait ended must reconcile it to false.
    setWaitingForSlot(SESSION_ID, true);
    expect(getWaitingForSlot(SESSION_ID)).toBe(true);

    openAgentSessionMock.mockResolvedValue(
      createOpenResponse(SESSION_ID, false),
    );
    renderSessionEvents();

    await waitFor(() => {
      expect(getWaitingForSlot(SESSION_ID)).toBe(false);
    });
  });
});