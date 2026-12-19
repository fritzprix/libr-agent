/**
 * useSessionHistorySearch child-session tests (#3685 split of the
 * 837-line `useSessionHistorySearch.test.ts`): merging child
 * sessions via `ensureSearchChildrenLoaded` and the
 * `listPageSessionIds` lifecycle — tracking, reset, and exclusion
 * of merged children. The mock preamble below is a verbatim copy of
 * the former monolith's setup; test bodies are unchanged. Cross-file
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

describe('useSessionHistorySearch child sessions and page ids', () => {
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
