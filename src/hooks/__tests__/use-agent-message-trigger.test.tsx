import { renderHook } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { useAgentMessageTrigger } from '../use-agent-message-trigger';

const tail = vi.hoisted(() => ({
  lastMessage: undefined as { id: string } | undefined,
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatMessageTail: () => ({ lastMessage: tail.lastMessage }),
}));

describe('useAgentMessageTrigger', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    tail.lastMessage = undefined;
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('keeps the pending refresh when re-renders land inside the debounce window', () => {
    // Regression: `callback`/`options` are fresh literals on every render,
    // so the effect re-runs on each render. A cleanup that cleared the
    // pending timeout dropped the refresh whenever any re-render landed
    // inside the debounce window (turn-end event churn reliably does),
    // leaving consumers such as the workspace panel with a stale file list.
    const callback = vi.fn();
    tail.lastMessage = { id: 'msg-1' };

    const { rerender } = renderHook(() =>
      useAgentMessageTrigger(callback, { debounceMs: 500 }),
    );

    rerender();
    rerender();

    vi.advanceTimersByTime(500);

    expect(callback).toHaveBeenCalledTimes(1);
  });

  it('fires once per new message identity and not on same-id re-renders', () => {
    const callback = vi.fn();
    tail.lastMessage = { id: 'msg-1' };

    const { rerender } = renderHook(() =>
      useAgentMessageTrigger(callback, { debounceMs: 500 }),
    );

    vi.advanceTimersByTime(500);
    expect(callback).toHaveBeenCalledTimes(1);

    tail.lastMessage = { id: 'msg-2' };
    rerender();
    vi.advanceTimersByTime(500);
    expect(callback).toHaveBeenCalledTimes(2);

    // Same-id re-renders must not schedule another refresh.
    rerender();
    rerender();
    vi.advanceTimersByTime(500);
    expect(callback).toHaveBeenCalledTimes(2);
  });

  it('does not fire while there is no message', () => {
    const callback = vi.fn();

    renderHook(() => useAgentMessageTrigger(callback, { debounceMs: 500 }));

    vi.advanceTimersByTime(500);
    expect(callback).not.toHaveBeenCalled();
  });
});