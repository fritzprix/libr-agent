import { renderHook, waitFor, act } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { Event, EventCallback } from '@tauri-apps/api/event';
import { listen } from '@tauri-apps/api/event';
import { openAgentSession } from '@/lib/backend/agent-commands';
import type { AgentOpenSessionResponse } from '@/models/agent-ipc';
import type { AgentEventPayload } from '../types';
import { clearOpenSessionViewCache } from '../openSessionViewCache';
import { useAgentSessionEvents } from '../useAgentSessionEvents';
import { useAgentSessionState } from '../useAgentSessionState';

vi.mock('react-router-dom', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(),
}));

vi.mock('sonner', () => ({
  toast: {
    info: vi.fn(),
    error: vi.fn(),
    success: vi.fn(),
    warn: vi.fn(),
  },
}));

vi.mock('@/lib/i18n', () => ({
  default: {
    t: (key: string) => `t:${key}`,
  },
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

const SESSION_ID = 'session-retrying-1';

function createOpenResponse(sessionId: string): AgentOpenSessionResponse {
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

function retryingEvent(
  attempt: number,
  maxRetries: number,
  sessionId = SESSION_ID,
): Event<AgentEventPayload> {
  return {
    event: 'agent:event',
    id: attempt,
    payload: { type: 'llmRetrying', sessionId, attempt, maxRetries },
  };
}

/** One event for each case that ends the turn or moves it on (#3398). */
function clearingEvents(): Event<AgentEventPayload>[] {
  const timestamp = Date.now();
  return [
    {
      event: 'agent:event',
      id: 10,
      payload: {
        type: 'llmStreamDelta',
        sessionId: SESSION_ID,
        responseMessageId: 'resp-1',
        provider: 'openai',
        delta: {},
      },
    },
    {
      event: 'agent:event',
      id: 11,
      payload: {
        type: 'messageAdded',
        sessionId: SESSION_ID,
        message: {
          id: 'msg-1',
          sessionId: SESSION_ID,
          role: 'assistant',
          content: [{ type: 'text', text: 'The answer.' }],
          createdAt: timestamp,
          updatedAt: timestamp,
        },
      },
    },
    {
      event: 'agent:event',
      id: 12,
      payload: {
        type: 'workflowError',
        sessionId: SESSION_ID,
        error: {
          type: 'AI_SERVICE_ERROR',
          displayMessage: 'The AI service failed.',
          recoverable: true,
        },
      },
    },
    {
      event: 'agent:event',
      id: 13,
      payload: {
        type: 'workflowCompleted',
        sessionId: SESSION_ID,
        reason: 'natural',
      },
    },
    {
      event: 'agent:event',
      id: 14,
      payload: {
        type: 'statusChanged',
        sessionId: SESSION_ID,
        status: 'idle',
      },
    },
  ];
}

describe('useAgentSessionEvents llmRetrying (#3398)', () => {
  let agentEventHandler: EventCallback<AgentEventPayload> | undefined;

  beforeEach(() => {
    vi.clearAllMocks();
    clearOpenSessionViewCache();
    agentEventHandler = undefined;
    listenMock.mockImplementation(async (_event, handler) => {
      agentEventHandler = handler as EventCallback<AgentEventPayload>;
      return () => {};
    });
    openAgentSessionMock.mockResolvedValue(createOpenResponse(SESSION_ID));
  });

  it('sets llmRetry when the client retries the call on its own', async () => {
    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    expect(result.current.llmRetry).toBeNull();

    act(() => {
      agentEventHandler?.(retryingEvent(1, 2));
    });

    expect(result.current.llmRetry).toEqual({ attempt: 1, maxRetries: 2 });

    act(() => {
      agentEventHandler?.(retryingEvent(2, 2));
    });

    expect(result.current.llmRetry).toEqual({ attempt: 2, maxRetries: 2 });
  });

  it('clears llmRetry on every event that ends or moves the turn', async () => {
    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    for (const event of clearingEvents()) {
      act(() => {
        agentEventHandler?.(retryingEvent(1, 2));
      });
      expect(result.current.llmRetry).toEqual({ attempt: 1, maxRetries: 2 });

      act(() => {
        agentEventHandler?.(event);
      });
      expect(result.current.llmRetry).toBeNull();
    }
  });

  it('ignores a retry notice that belongs to another session', async () => {
    const { result } = renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.(retryingEvent(1, 2, 'other-session'));
    });

    expect(result.current.llmRetry).toBeNull();
  });
});