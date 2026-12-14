import { renderHook, waitFor, act } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Event, EventCallback } from '@tauri-apps/api/event';
import { listen } from '@tauri-apps/api/event';
import { openAgentSession } from '@/lib/backend/agent-commands';
import type {
  AgentOpenSessionResponse,
  PreflightTokenMetrics,
} from '@/models/agent-ipc';
import type { AgentEventPayload } from '../types';
import {
  clearOpenSessionViewCache,
  getOpenSessionView,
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

const SESSION_ID = 'session-preflight-1';

function metrics(
  overrides: Partial<PreflightTokenMetrics> = {},
): PreflightTokenMetrics {
  return {
    conservativePromptTokens: 10_000,
    promptAnchoredTotalTokens: 12_000,
    safeInputTokenLimit: 100_000,
    measuredOutputTokensReserve: 4_000,
    effectiveInputBudget: 96_000,
    totalBudgetTokens: 14_000,
    systemPromptTokens: 3_000,
    toolsTokens: 1_500,
    selectedMessageCount: 12,
    compactSummaryInjected: false,
    preservedCalibrationRatio: null,
    ...overrides,
  };
}

function createOpenResponse(
  sessionId: string,
  preflightTokenMetrics: PreflightTokenMetrics | null,
): AgentOpenSessionResponse {
  const timestamp = Date.now();
  return {
    session: {
      id: sessionId,
      name: 'Session',
      status: 'idle',
      model: 'test-model',
      provider: 'test-provider',
      createdAt: timestamp,
      updatedAt: timestamp,
      executionMode: 'normal',
      workspaceIsolation: 'host',
    },
    messages: { items: [], hasMoreBefore: false, oldestCursor: null },
    pendingApprovals: [],
    runtimeState: {
      sequence: 1,
      phase: 'ready',
      proxy: { exists: true, mode: 'builtin_only', ready: true },
      initialization: { currentStep: 'done', result: 'success' },
      servers: [],
    },
    lastError: null,
    preflightTokenMetrics,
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

describe('useAgentSessionEvents restored preflight metrics (#3526)', () => {
  let agentEventHandler: EventCallback<AgentEventPayload> | undefined;

  beforeEach(() => {
    vi.clearAllMocks();
    clearOpenSessionViewCache();
    agentEventHandler = undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      agentEventHandler = handler as EventCallback<AgentEventPayload>;
      return () => {};
    });
  });

  it('paints the stored context usage when the session is reopened', async () => {
    const stored = metrics();
    openAgentSessionMock.mockResolvedValue(
      createOpenResponse(SESSION_ID, stored),
    );

    const { result } = renderSessionEvents();

    await waitFor(() => {
      expect(result.current.preflightTokenMetrics).toEqual(stored);
    });
  });

  it('keeps a live update that arrives while the open call is in flight', async () => {
    const stored = metrics({ promptAnchoredTotalTokens: 12_000 });
    const live = metrics({ promptAnchoredTotalTokens: 20_000 });
    let resolveOpen: ((response: AgentOpenSessionResponse) => void) | undefined;
    openAgentSessionMock.mockReturnValue(
      new Promise<AgentOpenSessionResponse>((resolve) => {
        resolveOpen = resolve;
      }),
    );

    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.({
        event: 'agent:event',
        id: 1,
        payload: {
          type: 'preflightTokenMetricsUpdated',
          sessionId: SESSION_ID,
          metrics: live,
        },
      } as unknown as Event<AgentEventPayload>);
    });

    await act(async () => {
      resolveOpen?.(createOpenResponse(SESSION_ID, stored));
      await Promise.resolve();
    });

    await waitFor(() => {
      expect(openAgentSessionMock).toHaveBeenCalledTimes(1);
    });
    // The stored snapshot is older than the event, so the live numbers win.
    expect(result.current.preflightTokenMetrics).toEqual(live);
  });

  it('caches the live update so a warm switch paints it', async () => {
    openAgentSessionMock.mockResolvedValue(createOpenResponse(SESSION_ID, null));

    renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });
    await waitFor(() => {
      expect(openAgentSessionMock).toHaveBeenCalledTimes(1);
    });

    const live = metrics({ promptAnchoredTotalTokens: 33_000 });
    act(() => {
      agentEventHandler?.({
        event: 'agent:event',
        id: 2,
        payload: {
          type: 'preflightTokenMetricsUpdated',
          sessionId: SESSION_ID,
          metrics: live,
        },
      } as unknown as Event<AgentEventPayload>);
    });

    expect(getOpenSessionView(SESSION_ID)?.preflightTokenMetrics).toEqual(live);
  });
});
