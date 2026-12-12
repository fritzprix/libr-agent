import { act, renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useSessionHistorySearch } from '../useSessionHistorySearch';
import type { AgentSession } from '@/models/agent';
import type { SessionStatus } from '@/lib/session-utils';
import {
  getWaitingForSlot,
  resetWaitingForSlotRegistry,
} from '@/lib/waiting-slot';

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

describe('useSessionHistorySearch', () => {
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

  it('uses browse sessions when search is empty', () => {
    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    expect(result.current.isServerSearchActive).toBe(false);
    expect(result.current.displaySessions).toEqual(browseSessions);
    expect(result.current.hasMoreSessions).toBe(true);
    expect(result.current.listPageSessionIds).toBeUndefined();
    expect(safeInvoke).not.toHaveBeenCalled();
  });

  it('requests server search with the query', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('hit-1', 'Alpha Hit', 2_000)],
      nextCursor: { updatedAt: 2_000, id: 'hit-1' },
    });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: 'alpha',
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledWith('agent_list_sessions', {
        request: { limit: 20, search: 'alpha' },
      });
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'hit-1',
      ]);
    });

    expect(result.current.isServerSearchActive).toBe(true);
    expect(result.current.clientSearchQuery).toBe('');
    expect(result.current.hasMoreSessions).toBe(true);
  });

  // #3435: the search view fetches the list directly without subscribing
  // to `agent:event`, so its payload must mirror into the shared
  // waiting-slot registry.
  it('mirrors the waiting-for-slot flag from the search payload', async () => {
    safeInvoke.mockResolvedValue({
      items: [
        {
          ...makeMetadata('wait-1', 'Waiting', 2_000),
          status: 'busy',
          waitingForSlot: true,
        },
      ],
      nextCursor: undefined,
    });

    renderHook(() =>
      useSessionHistorySearch({
        searchQuery: 'waiting',
        browseSessions,
        browseHasMore: false,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(getWaitingForSlot('wait-1')).toBe(true);
    });
  });

  it('forwards bookmarked and status filters to the server search request', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('hit-1', 'Alpha Hit', 2_000)],
      nextCursor: undefined,
    });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: 'alpha',
        bookmarkedOnly: true,
        statusFilter: 'busy',
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledWith('agent_list_sessions', {
        request: {
          limit: 20,
          search: 'alpha',
          bookmarkedOnly: true,
          status: 'busy',
        },
      });
    });

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(1);
    });
  });

  it('merges child sessions into the search result set', async () => {
    safeInvoke.mockImplementation(async (cmd: string) => {
      if (cmd === 'agent_list_sessions') {
        return {
          items: [makeMetadata('parent', 'Alpha Parent', 3_000)],
          nextCursor: undefined,
        };
      }
      if (cmd === 'agent_get_child_sessions') {
        return [
          {
            ...makeMetadata('child', 'Child Session', 2_000),
            parentSessionId: 'parent',
          },
        ];
      }
      throw new Error(`unexpected command: ${cmd}`);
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
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'parent',
      ]);
    });

    await act(async () => {
      await result.current.ensureSearchChildrenLoaded('parent');
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'parent',
        'child',
      ]);
    });

    expect(safeInvoke).toHaveBeenCalledWith('agent_get_child_sessions', {
      sessionId: 'parent',
    });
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

  it('removes search session trees and updates bookmarks locally', async () => {
    safeInvoke.mockResolvedValue({
      items: [
        makeMetadata('parent', 'Alpha Parent', 3_000),
        {
          ...makeMetadata('child', 'Alpha Child', 2_000),
          parentSessionId: 'parent',
        },
        makeMetadata('other', 'Alpha Other', 1_000),
      ],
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
      expect(result.current.displaySessions).toHaveLength(3);
    });

    act(() => {
      result.current.setSearchSessionBookmarked('other', true);
    });
    expect(
      result.current.displaySessions.find((session) => session.id === 'other')
        ?.isBookmarked,
    ).toBe(true);

    act(() => {
      result.current.removeSearchSessionTree('parent');
    });
    expect(result.current.displaySessions.map((session) => session.id)).toEqual([
      'other',
    ]);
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

  it('runs the server query with only the bookmark filter and no search text', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('bm-1', 'Bookmarked One', 2_000)],
      nextCursor: undefined,
    });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        bookmarkedOnly: true,
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    expect(result.current.isServerSearchActive).toBe(true);

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledWith('agent_list_sessions', {
        request: { limit: 20, search: '', bookmarkedOnly: true },
      });
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'bm-1',
      ]);
    });
    expect(result.current.isLoading).toBe(false);
    expect(result.current.clientSearchQuery).toBe('');
  });

  it('runs the server query with only the scheduled filter and no search text', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('sch-1', 'Scheduled One', 2_000)],
      nextCursor: undefined,
    });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        scheduledOnly: true,
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    expect(result.current.isServerSearchActive).toBe(true);

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledWith('agent_list_sessions', {
        request: { limit: 20, search: '', scheduledOnly: true },
      });
    });

    await waitFor(() => {
      expect(
        result.current.displaySessions.map((session) => session.id),
      ).toEqual(['sch-1']);
    });
    expect(result.current.isLoading).toBe(false);
    expect(result.current.clientSearchQuery).toBe('');
  });

  it('runs the server query with only the status filter and no search text', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('busy-1', 'Busy One', 2_000)],
      nextCursor: undefined,
    });

    const { result } = renderHook(() =>
      useSessionHistorySearch({
        searchQuery: '',
        statusFilter: 'busy',
        browseSessions,
        browseHasMore: true,
        browseLoading: false,
        browseLoadingMore: false,
        onBrowseLoadMore,
      }),
    );

    expect(result.current.isServerSearchActive).toBe(true);

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledWith('agent_list_sessions', {
        request: { limit: 20, search: '', status: 'busy' },
      });
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'busy-1',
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

  it('returns the browse list on the first render when the filter is turned off', async () => {
    safeInvoke.mockResolvedValue({
      items: [makeMetadata('bm-1', 'Bookmarked One', 2_000)],
      nextCursor: undefined,
    });

    const { result, rerender } = renderHook(
      ({ bookmarkedOnly }) =>
        useSessionHistorySearch({
          searchQuery: '',
          bookmarkedOnly,
          browseSessions,
          browseHasMore: true,
          browseLoading: false,
          browseLoadingMore: false,
          onBrowseLoadMore,
        }),
      { initialProps: { bookmarkedOnly: true } },
    );

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'bm-1',
      ]);
    });

    rerender({ bookmarkedOnly: false });

    expect(result.current.isServerSearchActive).toBe(false);
    expect(result.current.displaySessions).toEqual(browseSessions);
    expect(result.current.hasMoreSessions).toBe(true);
    expect(result.current.isLoading).toBe(false);
  });

  it('shows no rows and loading while the filter changes until the new first page arrives', async () => {
    safeInvoke.mockResolvedValueOnce({
      items: [makeMetadata('busy-1', 'Busy One', 3_000)],
      nextCursor: undefined,
    });

    let resolveSecondPage: ((value: unknown) => void) | undefined;
    safeInvoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveSecondPage = resolve;
        }),
    );

    const { result, rerender } = renderHook(
      ({ statusFilter }) =>
        useSessionHistorySearch({
          searchQuery: '',
          statusFilter,
          browseSessions,
          browseHasMore: false,
          browseLoading: false,
          browseLoadingMore: false,
          onBrowseLoadMore,
        }),
      { initialProps: { statusFilter: 'busy' as SessionStatus } },
    );

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'busy-1',
      ]);
    });

    rerender({ statusFilter: 'error' });

    expect(result.current.isServerSearchActive).toBe(true);
    expect(result.current.displaySessions).toEqual([]);
    expect(result.current.isLoading).toBe(true);

    await waitFor(() => {
      expect(safeInvoke).toHaveBeenCalledTimes(2);
    });
    expect(result.current.displaySessions).toEqual([]);
    expect(result.current.isLoading).toBe(true);

    resolveSecondPage?.({
      items: [makeMetadata('error-1', 'Error One', 2_000)],
      nextCursor: undefined,
    });

    await waitFor(() => {
      expect(result.current.displaySessions.map((session) => session.id)).toEqual([
        'error-1',
      ]);
    });
    expect(result.current.isLoading).toBe(false);
  });

  it('stops loading and shows no rows when the first page fails', async () => {
    safeInvoke.mockRejectedValue(new Error('list failed'));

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
      expect(result.current.isLoading).toBe(false);
    });

    expect(result.current.isServerSearchActive).toBe(true);
    expect(result.current.displaySessions).toEqual([]);
    expect(result.current.hasMoreSessions).toBe(false);
    // A failed first page leaves no counted page ids behind.
    expect(result.current.listPageSessionIds).toEqual(new Set());
  });

  it('tracks list page ids and excludes children merged by ensureSearchChildrenLoaded', async () => {
    safeInvoke
      .mockResolvedValueOnce({
        items: [makeMetadata('hit-1', 'Alpha One', 3_000)],
        nextCursor: { updatedAt: 3_000, id: 'hit-1' },
      })
      .mockResolvedValueOnce({
        items: [makeMetadata('hit-2', 'Alpha Two', 1_000)],
        nextCursor: undefined,
      })
      .mockImplementation(async (cmd: string) => {
        if (cmd === 'agent_get_child_sessions') {
          return [
            {
              ...makeMetadata('child-1', 'Child Session', 2_000),
              parentSessionId: 'hit-1',
            },
          ];
        }
        throw new Error(`unexpected command: ${cmd}`);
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
      expect(result.current.listPageSessionIds).toEqual(new Set(['hit-1']));
    });

    await act(async () => {
      await result.current.loadMore();
    });

    await waitFor(() => {
      expect(result.current.listPageSessionIds).toEqual(
        new Set(['hit-1', 'hit-2']),
      );
    });

    await act(async () => {
      await result.current.ensureSearchChildrenLoaded('hit-1');
    });

    await waitFor(() => {
      expect(result.current.displaySessions).toHaveLength(3);
    });
    expect(result.current.displaySessions.map((session) => session.id)).toContain(
      'child-1',
    );

    // The merged child is displayed but was not returned by a list page.
    expect(result.current.listPageSessionIds).toEqual(
      new Set(['hit-1', 'hit-2']),
    );
  });

  it('clears list page ids on reset and keeps them empty while the new first page loads', async () => {
    let resolvePendingFirstPage: ((value: unknown) => void) | undefined;
    safeInvoke
      .mockResolvedValueOnce({
        items: [makeMetadata('hit-1', 'Alpha One', 3_000)],
        nextCursor: undefined,
      })
      .mockImplementation(
        () =>
          new Promise((resolve) => {
            resolvePendingFirstPage = resolve;
          }),
      );

    const { result, rerender } = renderHook(
      ({ searchQuery }: { searchQuery: string }) =>
        useSessionHistorySearch({
          searchQuery,
          browseSessions,
          browseHasMore: false,
          browseLoading: false,
          browseLoadingMore: false,
          onBrowseLoadMore,
        }),
      { initialProps: { searchQuery: 'alpha' } },
    );

    await waitFor(() => {
      expect(result.current.listPageSessionIds).toEqual(new Set(['hit-1']));
    });

    // Clearing the search hits the reset branch: browse list, no ids.
    rerender({ searchQuery: '' });
    await waitFor(() => {
      expect(result.current.isServerSearchActive).toBe(false);
    });
    expect(result.current.listPageSessionIds).toBeUndefined();

    // A new server search starts; while its first page is pending, the ids
    // of the cleared previous search must not reappear.
    rerender({ searchQuery: 'beta' });
    await waitFor(() => {
      expect(result.current.listPageSessionIds).toEqual(new Set());
    });
    expect(result.current.isLoading).toBe(true);

    resolvePendingFirstPage?.({ items: [], nextCursor: undefined });
  });
});
