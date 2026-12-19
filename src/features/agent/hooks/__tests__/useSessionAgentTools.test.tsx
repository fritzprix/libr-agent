import { renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type {
  SessionRuntimeServerState,
  SessionToolOverride,
} from '@/models/agent-ipc';

const mocks = vi.hoisted(() => ({
  useAgentTools: vi.fn(() => ({
    availableTools: [],
    isLoading: false,
    error: null,
  })),
  buildMcpToolsDiscoveryRevision: vi.fn(
    (servers: SessionRuntimeServerState[], ready: boolean, key?: string) =>
      `${ready ? 'ready' : 'pending'}:${servers.length}:${key ?? ''}`,
  ),
  buildToolOverrideKey: vi.fn((override?: SessionToolOverride | null) =>
    override ? `override:${JSON.stringify(override)}` : 'override:none',
  ),
  sessionId: 'session-1' as string | undefined,
  isProxyReady: false,
  servers: [] as SessionRuntimeServerState[],
  toolConfigOverride: null as SessionToolOverride | null,
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({
    session: mocks.sessionId
      ? { id: mocks.sessionId, toolConfigOverride: mocks.toolConfigOverride }
      : null,
    isProxyReady: mocks.isProxyReady,
    runtimeState: { servers: mocks.servers },
  }),
}));

vi.mock('@/hooks/use-agent-tools', () => ({
  buildMcpToolsDiscoveryRevision: mocks.buildMcpToolsDiscoveryRevision,
  buildToolOverrideKey: mocks.buildToolOverrideKey,
  useAgentTools: mocks.useAgentTools,
}));

import { useSessionAgentTools } from '../useSessionAgentTools';

describe('useSessionAgentTools', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.sessionId = 'session-1';
    mocks.isProxyReady = false;
    mocks.toolConfigOverride = null;
    mocks.servers = [
      {
        name: 'stdio-slow',
        transport: 'stdio',
        status: 'connecting',
        toolCount: 0,
      },
    ];
  });

  it('passes discovery revision derived from runtime servers and proxy ready', () => {
    renderHook(() => useSessionAgentTools());

    expect(mocks.buildMcpToolsDiscoveryRevision).toHaveBeenCalledWith(
      [
        {
          name: 'stdio-slow',
          status: 'connecting',
          toolCount: 0,
        },
      ],
      false,
      'override:none',
    );
    expect(mocks.useAgentTools).toHaveBeenCalledWith('session-1', {
      discoveryRevision: 'pending:1:override:none',
    });
  });

  it('updates revision when session becomes proxy-ready', () => {
    mocks.isProxyReady = true;
    mocks.servers = [
      {
        name: 'stdio-slow',
        transport: 'stdio',
        status: 'ready',
        toolCount: 3,
      },
    ];

    renderHook(() => useSessionAgentTools());

    expect(mocks.useAgentTools).toHaveBeenCalledWith('session-1', {
      discoveryRevision: 'ready:1:override:none',
    });
  });

  it('#3522: keys the revision on the session tool override', () => {
    mocks.isProxyReady = true;
    mocks.toolConfigOverride = { builtinServices: ['planning'] };

    renderHook(() => useSessionAgentTools());

    expect(mocks.buildToolOverrideKey).toHaveBeenCalledWith({
      builtinServices: ['planning'],
    });
    expect(mocks.buildMcpToolsDiscoveryRevision).toHaveBeenCalledWith(
      [
        {
          name: 'stdio-slow',
          status: 'connecting',
          toolCount: 0,
        },
      ],
      true,
      'override:{"builtinServices":["planning"]}',
    );
    expect(mocks.useAgentTools).toHaveBeenCalledWith('session-1', {
      discoveryRevision: 'ready:1:override:{"builtinServices":["planning"]}',
    });
  });
});
