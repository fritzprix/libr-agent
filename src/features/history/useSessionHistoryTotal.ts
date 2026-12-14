import { useCallback, useEffect, useRef, useState } from 'react';
import { safeInvoke } from '@/lib/backend/core';
import { useDebouncedValue } from '@/features/knowledge/hooks/useDebouncedValue';
import { getLogger } from '@/lib/logger';
import type { AgentSessionListRequest } from '@/models/agent-ipc';
import type { SessionStatus } from '@/lib/session-utils';

const logger = getLogger('useSessionHistoryTotal');
/** Same debounce as the search hook so the count follows the settled query. */
const COUNT_DEBOUNCE_MS = 300;

interface UseSessionHistoryTotalArgs {
  searchQuery: string;
  bookmarkedOnly?: boolean;
  statusFilter?: 'all' | SessionStatus;
  /** Show the total of only sessions owned by a `GLOBAL` scheduled task (#3340). */
  scheduledOnly?: boolean;
  /** Bump to re-run the count immediately (e.g. refresh button). */
  refreshToken?: number;
}

interface UseSessionHistoryTotalResult {
  /**
   * Total sessions in the database matching the current filters, across all
   * pages. `undefined` means "not loaded yet" (or cleared for a scope change).
   */
  totalSessionCount: number | undefined;
  /**
   * Re-fetch the total after a mutation that changes it (delete, or a
   * bookmark toggle while the bookmarked filter is on). Keeps the old total
   * on screen until the new response arrives.
   */
  refreshTotal: () => void;
}

/**
 * Backend `total` for the History header count (#3353). Runs
 * `agent_count_sessions` with the same search/bookmark/status/scheduled scope
 * as the list query. A generation counter drops stale responses, matching
 * `useSessionHistorySearch`.
 */
export function useSessionHistoryTotal({
  searchQuery,
  bookmarkedOnly = false,
  statusFilter = 'all',
  scheduledOnly = false,
  refreshToken = 0,
}: UseSessionHistoryTotalArgs): UseSessionHistoryTotalResult {
  const debouncedSearchQuery = useDebouncedValue(
    searchQuery,
    COUNT_DEBOUNCE_MS,
  );
  const trimmedDebounced = debouncedSearchQuery.trim();

  const [totalSessionCount, setTotalSessionCount] = useState<
    number | undefined
  >(undefined);
  const generationRef = useRef(0);
  const scopeKeyRef = useRef<string | null>(null);
  const latestArgsRef = useRef({
    search: trimmedDebounced,
    bookmarkedOnly,
    statusFilter,
    scheduledOnly,
  });
  latestArgsRef.current = {
    search: trimmedDebounced,
    bookmarkedOnly,
    statusFilter,
    scheduledOnly,
  };

  const requestTotal = useCallback((clearStoredTotal: boolean) => {
    const generation = ++generationRef.current;
    const {
      search,
      bookmarkedOnly: nextBookmarkedOnly,
      statusFilter: nextStatusFilter,
      scheduledOnly: nextScheduledOnly,
    } = latestArgsRef.current;
    if (clearStoredTotal) {
      setTotalSessionCount(undefined);
    }
    const request: AgentSessionListRequest = { search };
    if (nextBookmarkedOnly) {
      request.bookmarkedOnly = true;
    }
    if (nextStatusFilter !== 'all') {
      request.status = nextStatusFilter;
    }
    if (nextScheduledOnly) {
      request.scheduledOnly = true;
    }
    void safeInvoke<number>('agent_count_sessions', { request })
      .then((total) => {
        if (generation !== generationRef.current) {
          return;
        }
        setTotalSessionCount(typeof total === 'number' ? total : undefined);
      })
      .catch((error) => {
        if (generation !== generationRef.current) {
          return;
        }
        logger.error('Failed to count sessions', error);
      });
  }, []);

  // Scope changes (initial load, search text, bookmark filter, status filter,
  // scheduled filter): clear the stored total until the new response arrives.
  useEffect(() => {
    const scopeKey = `${trimmedDebounced}\u0000${bookmarkedOnly}\u0000${statusFilter}\u0000${scheduledOnly}`;
    const scopeChanged = scopeKeyRef.current !== scopeKey;
    scopeKeyRef.current = scopeKey;
    requestTotal(scopeChanged);
  }, [
    trimmedDebounced,
    bookmarkedOnly,
    statusFilter,
    scheduledOnly,
    requestTotal,
  ]);

  // Refresh button: keep the old total until the new response arrives.
  const isFirstRefreshToken = useRef(true);
  useEffect(() => {
    if (isFirstRefreshToken.current) {
      isFirstRefreshToken.current = false;
      return;
    }
    requestTotal(false);
  }, [refreshToken, requestTotal]);

  const refreshTotal = useCallback(() => {
    requestTotal(false);
  }, [requestTotal]);

  return { totalSessionCount, refreshTotal };
}
