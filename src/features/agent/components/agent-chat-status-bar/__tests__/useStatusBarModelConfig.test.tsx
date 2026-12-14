import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { useStatusBarModelConfig } from '../useStatusBarModelConfig';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
  updateSessionConfig: vi.fn(),
  markModelChangedSinceError: vi.fn(),
  toastSuccess: vi.fn(),
  toastError: vi.fn(),
}));

const chatState = vi.hoisted(() => ({
  workflowStatus: 'idle' as 'idle' | 'busy' | 'paused' | 'error',
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSession: () => ({
    session: {
      id: 'session-123',
      assistant: { id: 'assistant-123' },
    },
    updateSessionConfig: mocks.updateSessionConfig,
    markModelChangedSinceError: mocks.markModelChangedSinceError,
  }),
}));

vi.mock('@/context/AgentSessionListContext', () => ({
  useAgentSessionListState: () => ({
    sessions: [],
  }),
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatState: () => ({
    workflowStatus: chatState.workflowStatus,
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { advanced: {} },
    update: vi.fn(),
  }),
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: mocks.safeInvoke,
}));

vi.mock('sonner', () => ({
  toast: {
    success: mocks.toastSuccess,
    error: mocks.toastError,
  },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    error: vi.fn(),
    warn: vi.fn(),
    debug: vi.fn(),
  }),
}));

describe('useStatusBarModelConfig (#3397)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    chatState.workflowStatus = 'idle';
    mocks.safeInvoke.mockImplementation((command: string) => {
      if (command === 'agent_get_descendant_session_ids') {
        return Promise.resolve([]);
      }
      return Promise.resolve({ success: true, message: 'updated' });
    });
  });

  it('marks the model change when the workflow is in error state', async () => {
    chatState.workflowStatus = 'error';
    const { result } = renderHook(() => useStatusBarModelConfig());

    await act(async () => {
      await result.current.handleConfigUpdate('claude-3-7-sonnet', 'anthropic');
    });

    expect(mocks.updateSessionConfig).toHaveBeenCalledWith(
      'claude-3-7-sonnet',
      'anthropic',
    );
    expect(mocks.markModelChangedSinceError).toHaveBeenCalledTimes(1);
    expect(mocks.toastSuccess).toHaveBeenCalledWith(
      'Model updated. Retry to recover the session.',
    );
  });

  it('does not mark the model change outside error state', async () => {
    chatState.workflowStatus = 'idle';
    const { result } = renderHook(() => useStatusBarModelConfig());

    await act(async () => {
      await result.current.handleConfigUpdate('claude-3-7-sonnet', 'anthropic');
    });

    expect(mocks.updateSessionConfig).toHaveBeenCalledWith(
      'claude-3-7-sonnet',
      'anthropic',
    );
    expect(mocks.markModelChangedSinceError).not.toHaveBeenCalled();
    expect(mocks.toastSuccess).not.toHaveBeenCalled();
  });
});