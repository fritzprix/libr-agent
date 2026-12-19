/**
 * useSessionHistorySearch pagination tests (#3685 split of the
 * 837-line `useSessionHistorySearch.test.ts`): `loadMore` cursor
 * pagination, stored-cursor continuation with empty search text,
 * and resetting `isLoadingMore` when a new search starts
 * mid-pagination. The mock preamble below is a verbatim copy of the
 * former monolith's setup; test bodies are unchanged. Cross-file
 * vi.mock does not apply in this vitest setup, so each suite repeats
 * the preamble.
 */

import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useSessionHistorySearch } from '../useSessionHistorySearch';
import type { AgentSession } from '@/models/agent';
import { resetWaitingForSlotRegistry } from '@/lib/waiting-slot';

const safeInvoke = vi.fn();
const listAssistants = vi.fn();

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: (...args: unknown[]) => safeInvoke(...args),
}));

vi.mock('@/lib/backend/assistants', () => ({
  listAssistants: (...args: unknown[]) => listAssistants(...args),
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

function makeSession(id: string, name: string, updatedAtMs: number): AgentSession {
  return {
    id,
    name,
    status: 'idle',
    model: 'gpt',
    provider: 'openai',
    createdAt: new Date(updatedAtMs),
    updatedAt: new Date(updatedAtMs),
    isBookmarked: false,
    executionMode: 'normal',
    workspaceIsolation: 'host',
  };
}

function makeMetadata(
  id: string,
  name: string,
  updatedAt: number,
): Record<string, unknown> {
  return {
    id,
    name,
    status: 'idle',
    model: 'gpt',
    provider: 'openai',
    createdAt: updatedAt,
    updatedAt,
    isBookmarked: false,
    executionMode: 'normal',
    workspaceIsolation: 'host',
  };
}

describe('useSessionHistorySearch pagination', () => {
  const browseSessions = [
    makeSession('browse-1', 'Browse One', 2_000),
    makeSession('browse-2', 'Browse Two', 1_000),
  ];
  const onBrowseLoadMore = vi.fn();

  beforeEach(() => {
    vi.clearAllMocks();
    listAssistants.mockResolvedValue([]);
    resetWaitingForSlotRegistry();
  });

  it('loads more search results with the same search cursor', async () => {
    safeInvoke
      .mockResolvedValueOnce({
        items: [makeMetadata('hit-1', 'Alpha One', 3_000)],
        nextCursor: { updatedAt: 3_000, id: 'hit-1' },
      })
      .mockResolvedValueOnce({
        items: [makeMetadata('hit-2', 'Alpha Two', 1_000)],
        nextCursor: undefined,
      });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: 'alpha',
        browseSessions,
        browseHasMore: false,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(1);
    });

    await act(async () => {
      await result.current.loadMore();
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'hit-1',
        'hit-2',
      ]);
    });

    expect(safeInvoke).toHaveBeenLastCalledWith('agent_list_sessions', {
      request: {
        cursor: { updatedAt: 3_000, id: 'hit-1' },
        limit: 20,
        search: 'alpha',
      },
    });
    expect(result.current.hasMoreSessions).toBe(false);
  });

  it('resets isLoadingMore when a new search starts during pagination', async () => {
    safeInvoke.mockResolvedValueOnce({
      items: [makeMetadata('hit-1', 'Alpha One', 3_000)],
      nextCursor: { updatedAt: 3_000, id: 'hit-1' },
    });

    let resolveLoadMore: ((value: unknown) => void) | undefined;
    safeInvoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveLoadMore = resolve;
        }),
    );

    const { result, rerender } = renderHook(
      ({ query }) =>
        useSessionHistorySearch({
          searchQuery: query,
          browseSessions,
          browseHasMore: false,
          browseLoading: false,
          browseLoadingMore: false,
          onBrowseLoadMore,
        }),
      { initialProps: { query: 'alpha' } },
    );

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(1);
    });

    act(() => {
      void result.current.loadMore();
    });

    await waitFor(() => {
      expect(result.current.isLoadingMore).toBe(true);
    });

    safeInvoke.mockResolvedValue({
      items: [makeMetadata('hit-beta', 'Beta', 1_000)],
      nextCursor: undefined,
    });

    rerender({ query: 'beta' });

    await waitFor(() => {
      expect(result.current.isLoadingMore).toBe(false);
    });

    resolveLoadMore?.({
      items: [makeMetadata('stale', 'Stale', 1_000)],
      nextCursor: undefined,
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'hit-beta',
      ]);
    });
  });

  it('loads more with the stored cursor and the same filter when search text is empty', async () => {
    safeInvoke
      .mockResolvedValueOnce({
        items: [makeMetadata('bm-1', 'BM One', 3_000)],
        nextCursor: { updatedAt: 3_000, id: 'bm-1' },
      })
      .mockResolvedValueOnce({
        items: [makeMetadata('bm-2', 'BM Two', 1_000)],
        nextCursor: undefined,
      });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        bookmarkedOnly: true,
        browseSessions,
        browseHasMore: false,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(1);
    });

    await act(async () => {
      await result.current.loadMore();
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'bm-1',
        'bm-2',
      ]);
    });

    expect(safeInvoke).toHaveBeenLastCalledWith('agent_list_sessions', {
      request: {
        limit: 20,
        search: '',
        cursor: { updatedAt: 3_000, id: 'bm-1' },
        bookmarkedOnly: true,
      },
    });
    expect(result.current.hasMoreSessions).toBe(false);
  });

  it('loads more with the stored cursor and the scheduled filter when search text is empty', async () => {
    safeInvoke
      .mockResolvedValueOnce({
        items: [makeMetadata('sch-1', 'Sch One', 3_000)],
        nextCursor: { updatedAt: 3_000, id: 'sch-1' },
      })
      .mockResolvedValueOnce({
        items: [makeMetadata('sch-2', 'Sch Two', 1_000)],
        nextCursor: undefined,
      });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        scheduledOnly: true,
        browseSessions,
        browseHasMore: false,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(1);
    });

    await act(async () => {
      await result.current.loadMore();
    });

    await waitFor(() => {
      expect(
        result.current.displaySessions.map((session) => session.id),
      ).toEqual(['sch-1', 'sch-2']);
    });

    expect(safeInvoke).toHaveBeenLastCalledWith('agent_list_sessions', {
      request: {
        limit: 20,
        search: '',
        cursor: { updatedAt: 3_000, id: 'sch-1' },
        scheduledOnly: true,
      },
    });
    expect(result.current.hasMoreSessions).toBe(false);
  });
});
