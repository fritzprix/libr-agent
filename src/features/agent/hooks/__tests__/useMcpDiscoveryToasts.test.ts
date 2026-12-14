import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

import type { SessionRuntimeServerState } from '@/models/agent-ipc';
import { useMcpDiscoveryToasts } from '../useMcpDiscoveryToasts';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
}));

vi.mock('sonner', () => ({
  toast: {
    loading: vi.fn(),
    success: vi.fn(),
    warning: vi.fn(),
    error: vi.fn(),
    dismiss: vi.fn(),
  },
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: mocks.safeInvoke,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) => {
      // Mirror i18next plural selection so tests can pin _one vs _other.
      if (options && typeof options.count === 'number') {
        return options.count === 1 ? `${key}_one` : `${key}_other`;
      }
      return key;
    },
  }),
}));

const readyServers: SessionRuntimeServerState[] = [
  {
    name: 'exa',
    transport: 'http',
    status: 'ready',
    toolCount: 2,
  },
];

type WarningOptions = {
  id?: string;
  duration?: number;
  action?: { label?: string; onClick?: () => void };
};

function warningCalls(): Array<[string, WarningOptions?]> {
  return vi.mocked(toast.warning).mock
    .calls as unknown as Array<[string, WarningOptions?]>;
}

describe('useMcpDiscoveryToasts', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
  });

  it('shows loading toast immediately while external MCP is initializing', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: false,
        phase: 'initializing',
        initResult: 'pending',
        servers: readyServers,
        sessionId: 's1',
        currentStep: 'Loading MCP: exa (0/1)',
      }),
    );

    expect(toast.loading).toHaveBeenCalledWith('Loading MCP: exa (0/1)', {
      id: 'mcp-discovery:s1',
    });
  });

  it('does not show loading toast during session hydration', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: false,
        phase: 'hydrating',
        initResult: 'pending',
        servers: [],
        sessionId: 's-fast',
        currentStep: 'Starting session...',
      }),
    );

    expect(toast.loading).not.toHaveBeenCalled();
  });

  it('shows success toast with deterministic ID when discovery completes', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: true,
        phase: 'ready',
        initResult: 'success',
        servers: readyServers,
        sessionId: 's1',
        currentStep: 'MCP ready: exa',
      }),
    );

    expect(toast.success).toHaveBeenCalledWith(
      'agent.statusBar.mcpResultSuccess',
      expect.objectContaining({ id: 'mcp-discovery:s1', duration: 2500 }),
    );
  });

  it('does not toast for builtin-only sessions that become ready', () => {
    let isProxyReady = false;
    let phase: 'hydrating' | 'ready' = 'hydrating';
    let initResult: 'pending' | 'success' = 'pending';

    const { rerender } = renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady,
        phase,
        initResult,
        servers: [],
        sessionId: 's-builtin',
        currentStep: 'Starting session...',
      }),
    );

    expect(toast.loading).not.toHaveBeenCalled();

    isProxyReady = true;
    phase = 'ready';
    initResult = 'success';
    rerender();

    expect(toast.success).not.toHaveBeenCalled();
    expect(toast.warning).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('shows one merged warning with the count when two servers fail', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: true,
        phase: 'failed',
        initResult: 'failed',
        servers: [
          {
            name: 'broken-a',
            transport: 'stdio',
            status: 'failed',
            toolCount: 0,
            error: 'boom a',
          },
          {
            name: 'broken-b',
            transport: 'http',
            status: 'failed',
            toolCount: 0,
            error: 'boom b',
          },
        ],
        sessionId: 's-two-fail',
      }),
    );

    expect(toast.warning).toHaveBeenCalledTimes(1);
    const [text, options] = warningCalls()[0] ?? [];
    expect(text).toBe('agent.statusBar.mcpServersFailed_other');
    expect(options).toEqual(
      expect.objectContaining({
        id: 'mcp-discovery:s-two-fail',
        duration: 8000,
      }),
    );
    expect(JSON.stringify([text, options])).not.toContain('boom');
    expect(toast.error).not.toHaveBeenCalled();
    expect(toast.success).not.toHaveBeenCalled();
  });

  it('shows singular text without raw error when one server fails', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: true,
        phase: 'degraded',
        initResult: 'partial',
        servers: [
          {
            name: 'broken',
            transport: 'stdio',
            status: 'failed',
            toolCount: 0,
            error: 'connection refused',
          },
          { name: 'http-ok', transport: 'http', status: 'ready', toolCount: 3 },
        ],
        sessionId: 's-one-fail',
      }),
    );

    expect(toast.warning).toHaveBeenCalledTimes(1);
    const [text, options] = warningCalls()[0] ?? [];
    expect(text).toBe('agent.statusBar.mcpServersFailed_one');
    expect(JSON.stringify([text, options])).not.toContain('connection refused');
  });

  it('retries every failed server once from the toast action and toasts again when the retry fails', async () => {
    const servers: SessionRuntimeServerState[] = [
      {
        name: 'broken-a',
        transport: 'stdio',
        status: 'failed',
        toolCount: 0,
        error: 'boom a',
      },
      {
        name: 'broken-b',
        transport: 'http',
        status: 'failed',
        toolCount: 0,
        error: 'boom b',
      },
    ];
    const props = {
      hasSession: true,
      isProxyReady: true,
      phase: 'failed' as const,
      initResult: 'failed' as const,
      servers,
      sessionId: 's-retry',
    };

    const { rerender } = renderHook(() => useMcpDiscoveryToasts(props));

    expect(toast.warning).toHaveBeenCalledTimes(1);
    const action = warningCalls()[0]?.[1]?.action;
    expect(action?.label).toBe('common.retry');
    expect(typeof action?.onClick).toBe('function');

    await act(async () => {
      action?.onClick?.();
    });

    expect(mocks.safeInvoke).toHaveBeenCalledTimes(2);
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 's-retry',
      serverName: 'broken-a',
    });
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 's-retry',
      serverName: 'broken-b',
    });

    // The retry did not fix the servers: the same failure toasts again.
    rerender({ ...props, servers: [...servers] });
    expect(toast.warning).toHaveBeenCalledTimes(2);
  });

  it('toasts again when another server fails after the first failure toast', () => {
    type Props = {
      phase: 'degraded' | 'failed';
      initResult: 'partial' | 'failed';
      servers: SessionRuntimeServerState[];
    };
    const initialProps: Props = {
      phase: 'degraded',
      initResult: 'partial',
      servers: [
        {
          name: 'broken',
          transport: 'stdio',
          status: 'failed',
          toolCount: 0,
          error: 'boom',
        },
        { name: 'http-ok', transport: 'http', status: 'ready', toolCount: 3 },
      ],
    };

    const { rerender } = renderHook(
      ({ phase, initResult, servers }: Props) =>
        useMcpDiscoveryToasts({
          hasSession: true,
          isProxyReady: true,
          phase,
          initResult,
          servers,
          sessionId: 's-later',
        }),
      { initialProps },
    );

    expect(toast.warning).toHaveBeenCalledTimes(1);
    expect(warningCalls()[0]?.[0]).toBe('agent.statusBar.mcpServersFailed_one');

    rerender({
      phase: 'failed',
      initResult: 'failed',
      servers: [
        {
          name: 'broken',
          transport: 'stdio',
          status: 'failed',
          toolCount: 0,
          error: 'boom',
        },
        {
          name: 'http-ok',
          transport: 'http',
          status: 'failed',
          toolCount: 0,
          error: 'HTTP 503',
        },
      ],
    });

    expect(toast.warning).toHaveBeenCalledTimes(2);
    expect(warningCalls()[1]?.[0]).toBe('agent.statusBar.mcpServersFailed_other');
  });

  it('shows no failure toast for partial discovery without failed servers', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: true,
        phase: 'degraded',
        initResult: 'partial',
        servers: [
          {
            name: 'slow-stdio',
            transport: 'stdio',
            status: 'timed_out',
            toolCount: 0,
            error: 'Tool discovery timed out',
          },
          {
            name: 'http-ok',
            transport: 'http',
            status: 'ready',
            toolCount: 3,
          },
        ],
        sessionId: 's-timeout',
      }),
    );

    expect(toast.warning).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('shows one generic warning without Retry when initialization fails with no server rows', () => {
    renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: false,
        phase: 'failed',
        initResult: 'failed',
        servers: [],
        sessionId: 's-fail-summary',
      }),
    );

    expect(toast.warning).toHaveBeenCalledTimes(1);
    const [text, options] = warningCalls()[0] ?? [];
    expect(text).toBe('agent.statusBar.mcpResultFailed');
    expect(options).toEqual(
      expect.objectContaining({
        id: 'mcp-discovery:s-fail-summary',
        duration: 8000,
      }),
    );
    expect(options?.action).toBeUndefined();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('dismisses discovery toast on unmount', () => {
    const { unmount } = renderHook(() =>
      useMcpDiscoveryToasts({
        hasSession: true,
        isProxyReady: false,
        phase: 'initializing',
        initResult: 'pending',
        servers: readyServers,
        sessionId: 's1',
      }),
    );

    vi.clearAllMocks();
    unmount();

    expect(toast.dismiss).toHaveBeenCalledWith('mcp-discovery:s1');
  });

  it('does not re-trigger result toast when switching back to an already-ready session', () => {
    let currentSessionId = 's1';
    const props = (sessionId: string) => ({
      hasSession: true,
      isProxyReady: true,
      phase: 'ready' as const,
      initResult: 'success' as const,
      servers: readyServers,
      sessionId,
    });

    const { rerender } = renderHook(() =>
      useMcpDiscoveryToasts(props(currentSessionId)),
    );

    expect(toast.success).toHaveBeenCalledTimes(1);

    // Switch to s2
    currentSessionId = 's2';
    rerender();
    expect(toast.success).toHaveBeenCalledTimes(2);

    vi.clearAllMocks();

    // Switch back to s1
    currentSessionId = 's1';
    rerender();

    // Should not re-fire toast.success for s1
    expect(toast.success).not.toHaveBeenCalled();
  });
});