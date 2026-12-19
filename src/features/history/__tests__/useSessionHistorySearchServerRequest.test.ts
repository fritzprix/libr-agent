/**
 * useSessionHistorySearch server-request tests (#3685 split of the
 * 837-line `useSessionHistorySearch.test.ts`): how the hook builds
 * the `agent_list_sessions` request from the search text and the
 * bookmarked, scheduled, and status filters. The mock preamble below
 * is a verbatim copy of the former monolith's setup; test bodies are
 * unchanged. Cross-file vi.mock does not apply in this vitest setup,
 * so each suite repeats the preamble.
 */

import { renderHook, waitFor } from '@testing-library/react';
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

describe('useSessionHistorySearch server search request', () => {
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
});
