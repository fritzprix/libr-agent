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
    t: (key: string, params?: { effort?: string; applied?: string }) =>
      `t:${key}:${params?.effort ?? ''}:${params?.applied ?? ''}`,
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

const SESSION_ID = 'session-effort-1';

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
  const actions = { persistViewedAt, clearStreamingMessage, onSessionGone: vi.fn() };
  return renderHook(() => {
    const stateProps = useAgentSessionState();
    useAgentSessionEvents(SESSION_ID, stateProps, actions);
    return stateProps.state;
  });
}

function effortOmittedEvent(
  sessionId: string,
  effort: string,
  id: number,
  applied?: string,
): Event<AgentEventPayload> {
  return {
    event: 'agent:event',
    id,
    payload: {
      type: 'llmEffortOmitted',
      sessionId,
      effort,
      ...(applied === undefined ? {} : { applied }),
    },
  };
}

describe('useAgentSessionEvents llmEffortOmitted (#3256)', () => {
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

  it('shows one toast naming the effort that was sent', async () => {
    const { toast } = await import('sonner');
    renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.(effortOmittedEvent(SESSION_ID, 'medium', 1));
    });

    expect(toast.info).toHaveBeenCalledTimes(1);
    const [message, options] = vi.mocked(toast.info).mock.calls[0] as unknown as [
      string,
      { id?: string },
    ];
    expect(message).toContain('medium');
    expect(options?.id).toBe(`effort-omitted:${SESSION_ID}`);
  });

  it('names the applied level when the retry used one (#3275)', async () => {
    const { toast } = await import('sonner');
    renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.(effortOmittedEvent(SESSION_ID, 'xhigh', 1, 'high'));
    });

    expect(toast.info).toHaveBeenCalledTimes(1);
    const [message] = vi.mocked(toast.info).mock.calls[0] as unknown as [string];
    expect(message).toContain('effortFallbackNotice');
    expect(message).toContain('xhigh');
    expect(message).toContain('high');
  });

  it('ignores an effort notice that belongs to another session', async () => {
    const { toast } = await import('sonner');
    renderSessionEvents();
    await waitFor(() => {
      expect(agentEventHandler).toBeDefined();
    });

    act(() => {
      agentEventHandler?.(effortOmittedEvent('other-session', 'medium', 1));
    });

    expect(toast.info).not.toHaveBeenCalled();
  });
});
