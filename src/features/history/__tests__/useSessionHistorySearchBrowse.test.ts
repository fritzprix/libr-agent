/**
 * useSessionHistorySearch browse-fallback tests (#3685 split of the
 * 837-line `useSessionHistorySearch.test.ts`): the hook shows the
 * browse list whenever server search is inactive — an empty query
 * without filters, or filters turned back off. Test bodies are unchanged; the shared builders now live in
 * `./useSessionHistorySearch.fixtures` (G1.1 on #3712) and only the
 * small `vi.mock` blocks stay per suite.
 */

import { renderHook, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useSessionHistorySearch } from '../useSessionHistorySearch';
import { makeMetadata, makeSession } from './useSessionHistorySearch.fixtures';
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

describe('useSessionHistorySearch browse fallback', () => {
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
});
