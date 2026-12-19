/**
 * useSessionHistorySearch result-handling tests (#3685 split of the
 * 837-line `useSessionHistorySearch.test.ts`): first-page result
 * behavior — waiting-slot registry mirroring, loading state while a
 * filter change refetches, first-page failure, and local
 * bookmark/tree mutations. The mock preamble below is a verbatim copy
 * of the former monolith's setup; test bodies are unchanged.
 * Cross-file vi.mock does not apply in this vitest setup, so each
 * suite repeats the preamble.
 */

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

describe('useSessionHistorySearch search result handling', () => {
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
});
