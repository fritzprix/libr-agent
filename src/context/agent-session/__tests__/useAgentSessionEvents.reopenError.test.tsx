import { renderHook, waitFor, act } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Event, EventCallback } from '@tauri-apps/api/event';
import { listen } from '@tauri-apps/api/event';
import { openAgentSession } from '@/lib/backend/agent-commands';
import type { AgentOpenSessionResponse } from '@/models/agent-ipc';
import type { AgentEventPayload } from '../types';
import { clearOpenSessionViewCache, getOpenSessionView, putOpenSessionView } from '../openSessionViewCache';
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

const SESSION_ID = 'session-reopen-1';

function createOpenResponse(
  sessionId: string,
  lastError: AgentOpenSessionResponse['lastError'],
  status: AgentOpenSessionResponse['session']['status'] = 'error',
): AgentOpenSessionResponse {
  const timestamp = Date.now();
  return {
    session: {
      id: sessionId,
      name: 'Session',
      status,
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
    lastError,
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

describe('useAgentSessionEvents reopen error guide (#3399)', () => {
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

  it('rebuilds the error guide from the stored summary when reopening', async () => {
    openAgentSessionMock.mockResolvedValue(
      createOpenResponse(SESSION_ID, {
        errorType: 'AUTHENTICATION_ERROR',
        errorClass: 'userFixable',
        errorCode: 'KEY_EXPIRED',
        recoverable: false,
      }),
    );

    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(result.current.error).not.toBeNull();
    });

    expect(result.current.error).toMatchObject({
      type: 'AUTHENTICATION_ERROR',
      displayMessage: '',
      recoverable: false,
      errorClass: 'userFixable',
    });
    // Details shows the stored code and no raw provider text.
    expect(result.current.error?.details?.errorCode).toBe('KEY_EXPIRED');
  });

  it('shows no error bubble when the stored summary is missing', async () => {
    openAgentSessionMock.mockResolvedValue(createOpenResponse(SESSION_ID, null));

    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });
    // Let the open settle before asserting the absence of an error.
    await waitFor(() => {
      expect(result.current.workflowStatus).toBe('error');
    });

    expect(result.current.error).toBeNull();
  });

  it('does not replace a live error when events mutated state during open', async () => {
    let resolveOpen: (response: AgentOpenSessionResponse) => void = () => {};
    openAgentSessionMock.mockImplementation(
      () =>
        new Promise<AgentOpenSessionResponse>((resolve) => {
          resolveOpen = resolve;
        }) as Promise<AgentOpenSessionResponse>,
    );

    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    const liveError = {
      type: 'NETWORK_ERROR' as const,
      displayMessage: 'live error text',
      recoverable: true,
    };
    act(() => {
      // Bump the live mutation epoch so the open result merges.
      agentEventHandler?.({
        event: 'agent:event',
        id: 1,
        payload: { type: 'messagesRemoved', sessionId: SESSION_ID, messageIds: [] },
      } as Event<AgentEventPayload>);
      agentEventHandler?.({
        event: 'agent:event',
        id: 2,
        payload: {
          type: 'workflowError',
          sessionId: SESSION_ID,
          error: liveError,
        },
      } as Event<AgentEventPayload>);
    });
    expect(result.current.error).toMatchObject({
      displayMessage: 'live error text',
    });

    await act(async () => {
      resolveOpen(
        createOpenResponse(SESSION_ID, {
          errorType: 'AUTHENTICATION_ERROR',
          errorClass: 'userFixable',
          errorCode: 'KEY_EXPIRED',
          recoverable: false,
        }),
      );
    });

    expect(result.current.error).toMatchObject({
      displayMessage: 'live error text',
      type: 'NETWORK_ERROR',
    });
  });

  it('clears the stale warm-cache error once the reopened session is busy (#3549)', async () => {
    // A previous visit cached an `error` snapshot for this session.
    putOpenSessionView(
      SESSION_ID,
      createOpenResponse(SESSION_ID, {
        errorType: 'AUTHENTICATION_ERROR',
        errorClass: 'userFixable',
        errorCode: 'KEY_EXPIRED',
        recoverable: false,
      }),
    );

    let resolveOpen: (response: AgentOpenSessionResponse) => void = () => {};
    openAgentSessionMock.mockImplementation(
      () =>
        new Promise<AgentOpenSessionResponse>((resolve) => {
          resolveOpen = resolve;
        }) as Promise<AgentOpenSessionResponse>,
    );

    const { result } = renderSessionEvents();

    // The warm paint restores the previous error before open() answers.
    await waitFor(() => {
      expect(result.current.error).not.toBeNull();
    });
    expect(result.current.workflowStatus).toBe('error');

    await act(async () => {
      resolveOpen(createOpenResponse(SESSION_ID, null, 'busy'));
    });

    await waitFor(() => {
      expect(result.current.workflowStatus).toBe('busy');
    });
    // The session runs again: no stale ErrorBubble beside the busy indicator.
    expect(result.current.error).toBeNull();
    expect(result.current.llmError).toBeNull();
  });

  it('moves the warm-switch cache to busy when the workflow starts (#3549)', async () => {
    putOpenSessionView(
      SESSION_ID,
      createOpenResponse(SESSION_ID, {
        errorType: 'AUTHENTICATION_ERROR',
        errorClass: 'userFixable',
        errorCode: 'KEY_EXPIRED',
        recoverable: false,
      }),
    );

    openAgentSessionMock.mockImplementation(
      () =>
        new Promise<AgentOpenSessionResponse>(() => {}) as Promise<AgentOpenSessionResponse>,
    );

    renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.({
        event: 'agent:event',
        id: 1,
        payload: { type: 'workflowStarted', sessionId: SESSION_ID },
      } as Event<AgentEventPayload>);
    });

    // Switching back now paints `busy` instead of resurrecting the old error.
    expect(getOpenSessionView(SESSION_ID)?.session.status).toBe('busy');
    expect(getOpenSessionView(SESSION_ID)?.lastError).toBeNull();
  });
});