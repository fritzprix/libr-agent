import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useSessionHistoryTotal } from '../useSessionHistoryTotal';

const safeInvoke = vi.fn();

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: (...args: unknown[]) => safeInvoke(...args),
}));

vi.mock('@/features/knowledge/hooks/useDebouncedValue', () => ({
  useDebouncedValue: <T,>(value: T) => value,
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

describe('useSessionHistoryTotal', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('fetches the total on mount and stores it', async () => {
    safeInvoke.mockResolvedValue(7);

    const { result } = renderHook(() =>
      useSessionHistoryTotal({ searchQuery: '' }),
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(7);
    });

    expect(safeInvoke).toHaveBeenCalledWith('agent_count_sessions', {
      request: { search: '' },
    });
  });

  it('forwards the bookmark and status filters to the count request', async () => {
    safeInvoke.mockResolvedValue(2);

    const { result } = renderHook(() =>
      useSessionHistoryTotal({
        searchQuery: 'alpha',
        bookmarkedOnly: true,
        statusFilter: 'busy',
      }),
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(2);
    });

    expect(safeInvoke).toHaveBeenCalledWith('agent_count_sessions', {
      request: { search: 'alpha', bookmarkedOnly: true, status: 'busy' },
    });
  });

  it('forwards the scheduled filter to the count request', async () => {
    safeInvoke.mockResolvedValue(3);

    const { result } = renderHook(() =>
      useSessionHistoryTotal({
        searchQuery: '',
        scheduledOnly: true,
      }),
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(3);
    });

    expect(safeInvoke).toHaveBeenCalledWith('agent_count_sessions', {
      request: { search: '', scheduledOnly: true },
    });
  });

  it('clears the stored total when the scope changes and refetches', async () => {
    let resolveSecond: ((value: number) => void) | undefined;
    safeInvoke
      .mockResolvedValueOnce(7)
      .mockImplementationOnce(
        () =>
          new Promise<number>((resolve) => {
            resolveSecond = resolve;
          }),
      );

    const { result, rerender } = renderHook(
      ({ searchQuery }: { searchQuery: string }) =>
        useSessionHistoryTotal({ searchQuery }),
      { initialProps: { searchQuery: '' } },
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(7);
    });

    rerender({ searchQuery: 'alpha' });

    // The scope change clears the old total until the new response arrives.
    await waitFor(() => {
      expect(result.current.totalSessionCount).toBeUndefined();
    });

    resolveSecond?.(3);

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(3);
    });
  });

  it('keeps the old total when the refresh token bumps', async () => {
    let resolveRefresh: ((value: number) => void) | undefined;
    safeInvoke
      .mockResolvedValueOnce(7)
      .mockImplementationOnce(
        () =>
          new Promise<number>((resolve) => {
            resolveRefresh = resolve;
          }),
      );

    const { result, rerender } = renderHook(
      ({ refreshToken }: { refreshToken: number }) =>
        useSessionHistoryTotal({ searchQuery: '', refreshToken }),
      { initialProps: { refreshToken: 0 } },
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(7);
    });

    rerender({ refreshToken: 1 });

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledTimes(2);
    });

    // The refresh keeps the old total on screen until the new response.
    expect(result.current.totalSessionCount).toBe(7);

    resolveRefresh?.(9);

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(9);
    });
  });

  it('refreshTotal refetches without clearing the stored total', async () => {
    safeInvoke.mockResolvedValue(7);

    const { result } = renderHook(() =>
      useSessionHistoryTotal({ searchQuery: '' }),
    );

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(7);
    });

    act(() => {
      result.current.refreshTotal();
    });

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledTimes(2);
    });
    expect(result.current.totalSessionCount).toBe(7);
  });

  it('drops a stale response when a newer request is in flight', async () => {
    let resolveFirst: ((value: number) => void) | undefined;
    safeInvoke
      .mockImplementationOnce(
        () =>
          new Promise<number>((resolve) => {
            resolveFirst = resolve;
          }),
      )
      .mockResolvedValueOnce(3);

    const { result, rerender } = renderHook(
      ({ searchQuery }: { searchQuery: string }) =>
        useSessionHistoryTotal({ searchQuery }),
      { initialProps: { searchQuery: 'alpha' } },
    );

    // The first request (scope 'alpha') is still pending; the scope change
    // triggers a newer request that resolves first.
    rerender({ searchQuery: 'beta' });

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(3);
    });

    // The stale first response must not replace the newer total.
    act(() => {
      resolveFirst?.(99);
    });

    await waitFor(() => {
      expect(result.current.totalSessionCount).toBe(3);
    });
    expect(safeInvoke).toHaveBeenCalledTimes(2);
  });
});