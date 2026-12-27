import { act, renderHook } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import { useAgentSessionState } from '../agent-session/useAgentSessionState';

describe('useAgentSessionState hydration loading (#3821)', () => {
  it('starts with isSessionLoading true before any runtime phase change', () => {
    const { result } = renderHook(() => useAgentSessionState());

    expect(result.current.state.session).toBeNull();
    expect(result.current.state.runtimeState.phase).toBe('not_started');
    expect(result.current.state.isSessionLoading).toBe(true);
  });
});

describe('useAgentSessionState retryAfterModelChange (#3397)', () => {
  it('starts false and becomes true after markModelChangedSinceError', () => {
    const { result } = renderHook(() => useAgentSessionState());

    expect(result.current.state.retryAfterModelChange).toBe(false);

    act(() => {
      result.current.setters.markModelChangedSinceError();
    });

    expect(result.current.state.retryAfterModelChange).toBe(true);
  });

  it('resets to false when a new error is set', () => {
    const { result } = renderHook(() => useAgentSessionState());

    act(() => {
      result.current.setters.markModelChangedSinceError();
      result.current.setters.setError('boom');
    });

    expect(result.current.state.error).not.toBeNull();
    expect(result.current.state.retryAfterModelChange).toBe(false);
  });

  it('resets to false when the error is cleared', () => {
    const { result } = renderHook(() => useAgentSessionState());

    act(() => {
      result.current.setters.setError('boom');
      result.current.setters.markModelChangedSinceError();
      result.current.setters.setError(null);
    });

    expect(result.current.state.error).toBeNull();
    expect(result.current.state.retryAfterModelChange).toBe(false);
  });

  it('resets to false when clearSessionHistory runs', () => {
    const { result } = renderHook(() => useAgentSessionState());

    act(() => {
      result.current.setters.markModelChangedSinceError();
      result.current.setters.clearSessionHistory();
    });

    expect(result.current.state.retryAfterModelChange).toBe(false);
  });
});