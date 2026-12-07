import type { AgentSession } from '@/models/agent';
import { buildChildrenMap } from '@/lib/session-utils';

const STATUS_PRIORITY: Record<string, number> = {
  busy: 1,
  idle: 2,
  paused: 3,
  error: 4,
};

export interface SidebarSessionRow {
  session: AgentSession;
  nestingLevel: number;
  hasExpandableChildren: boolean;
  isExpanded: boolean;
}

export interface SidebarSessionPartition {
  /** Human sessions shown under "Recent Sessions". */
  recent: AgentSession[];
  /** Sessions owned by a scheduled task, shown under "Scheduled" (#3265). */
  scheduled: AgentSession[];
}

/**
 * Splits sessions into task-owned and human sessions. A session whose id is a
 * scheduled task's `sessionId` belongs to the separate "Scheduled" group;
 * in-session callback sessions are not in `scheduledSessionIds` and stay in
 * "Recent Sessions" (out of scope for #3265).
 */
export function partitionScheduledSessions(
  sessions: AgentSession[],
  scheduledSessionIds: Set<string>,
): SidebarSessionPartition {
  if (scheduledSessionIds.size === 0) {
    return { recent: sessions, scheduled: [] };
  }
  const recent: AgentSession[] = [];
  const scheduled: AgentSession[] = [];
  for (const session of sessions) {
    if (scheduledSessionIds.has(session.id)) {
      scheduled.push(session);
    } else {
      recent.push(session);
    }
  }
  return { recent, scheduled };
}

function compareSessionsBySidebarPriority(
  a: AgentSession,
  b: AgentSession,
): number {
  const statusDiff =
    (STATUS_PRIORITY[a.status] ?? 9) - (STATUS_PRIORITY[b.status] ?? 9);
  if (statusDiff !== 0) {
    return statusDiff;
  }
  return (
    (b.updatedAt ?? b.createdAt).getTime() -
    (a.updatedAt ?? a.createdAt).getTime()
  );
}

/**
 * Builds visible Recent Sessions rows for the app sidebar.
 * Roots are sorted by status priority then recency. Children appear only when
 * their parent id is in `expandedSessionIds`.
 */
export function buildSidebarSessionRows(
  sessions: AgentSession[],
  expandedSessionIds: Set<string>,
  knownDirectChildCountByParentId: Map<string, number> = new Map(),
): SidebarSessionRow[] {
  const sortedSessions = [...sessions].sort(compareSessionsBySidebarPriority);
  const sessionById = new Map(
    sortedSessions.map((session) => [session.id, session]),
  );
  const childrenByParent = buildChildrenMap(sortedSessions);

  for (const children of childrenByParent.values()) {
    children.sort(compareSessionsBySidebarPriority);
  }

  const roots = sortedSessions.filter(
    (session) =>
      !session.parentSessionId || !sessionById.has(session.parentSessionId),
  );

  const rows: SidebarSessionRow[] = [];

  const walk = (session: AgentSession, nestingLevel: number) => {
    const loadedChildren = childrenByParent.get(session.id) ?? [];
    const knownDirectChildCount =
      knownDirectChildCountByParentId.get(session.id) ?? 0;
    const hasExpandableChildren =
      loadedChildren.length > 0 || knownDirectChildCount > 0;
    const isExpanded =
      hasExpandableChildren && expandedSessionIds.has(session.id);

    rows.push({
      session,
      nestingLevel,
      hasExpandableChildren,
      isExpanded,
    });

    if (!isExpanded) {
      return;
    }

    loadedChildren.forEach((child) => {
      walk(child, nestingLevel + 1);
    });
  };

  roots.forEach((root) => {
    walk(root, 0);
  });

  return rows;
}
