import { describe, expect, it } from 'vitest';
import type { AgentSession } from '@/models/agent';
import { computeSessionTree } from '../session-tree';
import type { SessionHistoryTranslate } from '../session-history-utils';

const t = ((key: string, defaultString?: string) =>
  defaultString ?? key) as SessionHistoryTranslate;

function createSession(
  id: string,
  name: string,
  overrides: Partial<AgentSession> = {},
): AgentSession {
  return {
    id,
    name,
    status: 'idle',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: new Date('2026-03-20T00:00:00Z'),
    executionMode: 'normal',
    ...overrides,
  };
}

describe('computeSessionTree', () => {
  it('shows expand for parents with filtered-out children', () => {
    const parentId = 'parent';
    const sessions: AgentSession[] = [
      createSession(parentId, 'Parent', { status: 'busy', lineageId: parentId }),
      createSession('child-1', 'Child 1', {
        parentSessionId: parentId,
        lineageId: parentId,
        status: 'idle',
      }),
      createSession('child-2', 'Child 2', {
        parentSessionId: parentId,
        lineageId: parentId,
        status: 'idle',
      }),
    ];

    const { displayRows } = computeSessionTree({
      deferredSessions: sessions,
      selectedLineageId: null,
      showBookmarkedOnly: false,
      showScheduledOnly: false,
      activeStatusFilter: 'busy',
      deferredSearchQuery: '',
      activeSortKey: 'updatedAt',
      activeSortDirection: 'desc',
      manuallyExpandedSessionIds: new Set(),
      collapsedAutoExpandedSessionIds: new Set(),
      descendantStatusCounts: new Map(),
      t,
    });

    const parentRow = displayRows.find((row) => row.session.id === parentId);
    expect(parentRow?.hasExpandableChildren).toBe(true);
    expect(parentRow?.totalChildrenCount).toBe(2);
    expect(parentRow?.hiddenChildrenCount).toBe(2);
    expect(parentRow?.unloadedChildrenCount).toBe(0);
  });

  it('uses known direct child counts when children are not loaded', () => {
    const parentId = 'parent';
    const sessions: AgentSession[] = [
      createSession(parentId, 'Parent', { status: 'busy', lineageId: parentId }),
    ];

    const knownDirectChildCountByParentId = new Map([[parentId, 3]]);

    const { displayRows } = computeSessionTree({
      deferredSessions: sessions,
      selectedLineageId: null,
      showBookmarkedOnly: false,
      showScheduledOnly: false,
      activeStatusFilter: 'all',
      deferredSearchQuery: '',
      activeSortKey: 'updatedAt',
      activeSortDirection: 'desc',
      manuallyExpandedSessionIds: new Set(),
      collapsedAutoExpandedSessionIds: new Set(),
      descendantStatusCounts: new Map(),
      knownDirectChildCountByParentId,
      t,
    });

    const parentRow = displayRows.find((row) => row.session.id === parentId);
    expect(parentRow?.hasExpandableChildren).toBe(true);
    expect(parentRow?.totalChildrenCount).toBe(3);
    expect(parentRow?.unloadedChildrenCount).toBe(3);
    expect(parentRow?.hiddenChildrenCount).toBe(0);
  });

  it('hides children hidden by search while keeping expand visible', () => {
    const parentId = 'parent';
    const sessions: AgentSession[] = [
      createSession(parentId, 'Parent Org', { lineageId: parentId }),
      createSession('child', 'Different Name', {
        parentSessionId: parentId,
        lineageId: parentId,
      }),
    ];

    const { displayRows } = computeSessionTree({
      deferredSessions: sessions,
      selectedLineageId: null,
      showBookmarkedOnly: false,
      showScheduledOnly: false,
      activeStatusFilter: 'all',
      deferredSearchQuery: 'Parent Org',
      activeSortKey: 'updatedAt',
      activeSortDirection: 'desc',
      manuallyExpandedSessionIds: new Set(),
      collapsedAutoExpandedSessionIds: new Set(),
      descendantStatusCounts: new Map(),
      t,
    });

    const parentRow = displayRows.find((row) => row.session.id === parentId);
    expect(parentRow?.hasExpandableChildren).toBe(true);
    expect(parentRow?.hiddenChildrenCount).toBe(1);
  });

  it('counts only page-returned sessions in matchedSessionCount when countedSessionIds is given', () => {
    const sessions: AgentSession[] = [
      createSession('page-1', 'Alpha One', { lineageId: 'page-1' }),
      createSession('page-2', 'Alpha Two', { lineageId: 'page-2' }),
      createSession('child-1', 'Child Session', {
        parentSessionId: 'page-1',
        lineageId: 'page-1',
      }),
    ];

    const baseParams = {
      deferredSessions: sessions,
      selectedLineageId: null,
      showBookmarkedOnly: false,
      showScheduledOnly: false,
      activeStatusFilter: 'all' as const,
      deferredSearchQuery: '',
      activeSortKey: 'updatedAt' as const,
      activeSortDirection: 'desc' as const,
      manuallyExpandedSessionIds: new Set<string>(),
      collapsedAutoExpandedSessionIds: new Set<string>(),
      descendantStatusCounts: new Map(),
      t,
    };

    const withIds = computeSessionTree({
      ...baseParams,
      countedSessionIds: new Set(['page-1', 'page-2']),
    });
    const withoutIds = computeSessionTree(baseParams);

    // All three sessions match the empty search, but only the two returned
    // by the list pages count as visible.
    expect(withIds.matchedSessionCount).toBe(2);
    expect(withoutIds.matchedSessionCount).toBe(3);

    // The counted subset does not change the rows.
    expect(withIds.displayRows.map((row) => row.session.id)).toEqual(
      withoutIds.displayRows.map((row) => row.session.id),
    );
  });
});
