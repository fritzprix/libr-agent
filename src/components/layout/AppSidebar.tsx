import { useCallback, useMemo, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import {
  Bot,
  History,
  BookmarkCheck,
  Network,
  Settings,
  Users,
  BookOpen,
  Blocks,
  Clock,
  Database,
  ChevronDown,
  ChevronRight,
  Loader2,
} from 'lucide-react';
import { Link, useLocation } from 'react-router-dom';
import { toast } from 'sonner';
import { LibrAgentLogo } from '../common/LibrAgentLogo';
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  useSidebar,
} from '../ui/sidebar';
import { Badge } from '../ui/badge';
import {
  useAgentSessionListActions,
  useAgentSessionListState,
} from '@/context/AgentSessionListContext';
import { useUpdateContext } from '@/context/UpdateContext';
import { useInfiniteScroll } from '@/features/agent/components/use-session-scroll';
import { useKnownDirectChildCounts } from '@/features/agent/components/use-known-direct-child-counts';
import { getLogger } from '@/lib/logger';
import { cn } from '@/lib/utils';
import { SidebarSessionEntry } from './SidebarSessionEntry';
import {
  buildSidebarSessionRows,
  partitionScheduledSessions,
} from './sidebar-recent-sessions';
import { useScheduledTasks } from '@/features/scheduled-tasks/hooks/useScheduledTasks';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';

const logger = getLogger('AppSidebar');

export default function AppSidebar() {
  const { t } = useTranslation();
  const { state } = useSidebar();
  const location = useLocation();
  const isCollapsed = state === 'collapsed';
  const { status: updateStatus } = useUpdateContext();
  const hasUpdate = updateStatus === 'available';

  const {
    sessions,
    hasMoreSessions,
    isLoadingMoreSessions,
    loadingChildrenParentIds,
  } = useAgentSessionListState();
  const { loadMoreSessions, ensureChildrenLoaded } =
    useAgentSessionListActions();

  const recentSessionsRootRef = useRef<HTMLDivElement | null>(null);
  const loadMoreSentinelRef = useRef<HTMLDivElement | null>(null);
  const [expandedSessionIds, setExpandedSessionIds] = useState<Set<string>>(
    () => new Set(),
  );
  // #3265: task-owned sessions live in their own collapsible group, collapsed
  // by default.
  const [scheduledGroupExpanded, setScheduledGroupExpanded] = useState(false);
  const { tasks: scheduledTasks } = useScheduledTasks();

  const taskBySessionId = useMemo(() => {
    const map = new Map<string, ScheduledTask>();
    for (const task of scheduledTasks) {
      if (task.sessionId) {
        map.set(task.sessionId, task);
      }
    }
    return map;
  }, [scheduledTasks]);

  const { recent: recentSessionList, scheduled: scheduledSessionList } =
    useMemo(
      () =>
        partitionScheduledSessions(sessions, new Set(taskBySessionId.keys())),
      [sessions, taskBySessionId],
    );

  const knownDirectChildCountByParentId = useKnownDirectChildCounts(
    sessions,
    hasMoreSessions,
  );

  const bookmarkedCount = useMemo(
    () => sessions.filter((session) => session.isBookmarked === true).length,
    [sessions],
  );

  const recentSessions = useMemo(
    () =>
      buildSidebarSessionRows(
        recentSessionList,
        expandedSessionIds,
        knownDirectChildCountByParentId,
      ),
    [recentSessionList, expandedSessionIds, knownDirectChildCountByParentId],
  );

  const handleLoadMore = useCallback(() => {
    void loadMoreSessions().catch((error) => {
      logger.error('Failed to load more sessions', error);
      toast.error(
        t(
          'sessionHistory.toasts.loadMoreFailed',
          'Failed to load more sessions',
        ),
      );
    });
  }, [loadMoreSessions, t]);

  const handleToggleExpand = useCallback(
    (sessionId: string) => {
      setExpandedSessionIds((previous) => {
        const next = new Set(previous);
        if (next.has(sessionId)) {
          next.delete(sessionId);
        } else {
          next.add(sessionId);
          void ensureChildrenLoaded(sessionId).catch((error) => {
            logger.error('Failed to load session children', {
              sessionId,
              error,
            });
            toast.error(
              t(
                'sessionHistory.toasts.loadChildrenFailed',
                'Failed to load child sessions',
              ),
            );
          });
        }
        return next;
      });
    },
    [ensureChildrenLoaded, t],
  );

  useInfiniteScroll({
    rootRef: recentSessionsRootRef,
    loadMoreSentinelRef,
    hasMoreSessions,
    isLoadingMoreSessions,
    onLoadMore: handleLoadMore,
    displayRowsLength: recentSessions.length,
  });

  return (
    <Sidebar className="border-r bg-sidebar" collapsible="icon">
      <SidebarHeader className="h-16 border-b shrink-0 p-0 flex flex-row items-center">
        <div
          className={cn(
            'flex flex-row items-center justify-center gap-2 transition-all duration-300 ease-in-out w-full',
            isCollapsed ? 'px-2' : 'px-4',
          )}
        >
          <LibrAgentLogo
            size={isCollapsed ? 24 : 32}
            className="transition-all duration-300"
          />
          <span
            className={cn(
              'font-medium text-2xl whitespace-nowrap transition-all duration-300 ease-in-out',
              isCollapsed
                ? 'opacity-0 w-0 overflow-hidden'
                : 'opacity-100 w-auto',
            )}
          >
            {t('appName')}
          </span>
        </div>
      </SidebarHeader>

      <SidebarContent className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {/* Main Section */}
        <SidebarGroup className="shrink-0">
          <SidebarGroupContent>
            <SidebarMenu>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname.startsWith('/history')}
                  tooltip={t('sidebar.history')}
                >
                  <Link
                    to="/history"
                    className="flex w-full items-center gap-2"
                  >
                    <History className="shrink-0" />
                    <span>{t('sidebar.history')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={
                    location.pathname.startsWith('/history') &&
                    location.hash === '#bookmarked-sessions'
                  }
                  tooltip={t('sidebar.bookmarked', 'Bookmarked')}
                >
                  <Link
                    to="/history#bookmarked-sessions"
                    className="flex w-full items-center justify-between gap-2"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <BookmarkCheck className="shrink-0" />
                      <span className="truncate">
                        {t('sidebar.bookmarked', 'Bookmarked')}
                      </span>
                    </div>
                    {!isCollapsed &&
                      bookmarkedCount > 0 &&
                      !hasMoreSessions && (
                        <Badge
                          variant="secondary"
                          className="h-5 shrink-0 px-1.5"
                        >
                          {bookmarkedCount}
                        </Badge>
                      )}
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname.startsWith('/agent')}
                  tooltip={t('sidebar.chat')}
                >
                  <Link to="/agent" className="flex w-full items-center gap-2">
                    <Bot className="shrink-0" />
                    <span>{t('sidebar.chat')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>

        {/* Library Section */}
        <SidebarGroup className="shrink-0">
          <SidebarGroupLabel className="text-sm font-semibold uppercase tracking-wide mb-2">
            {t('sidebar.library')}
          </SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname.startsWith('/knowledge')}
                  tooltip={t('sidebar.knowledge')}
                >
                  <Link
                    to="/knowledge"
                    className="flex w-full items-center gap-2"
                  >
                    <Database className="shrink-0" />
                    <span>{t('sidebar.knowledge')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname === '/assistants'}
                  tooltip={t('sidebar.assistants')}
                >
                  <Link
                    to="/assistants"
                    className="flex w-full items-center gap-2"
                  >
                    <Users className="shrink-0" />
                    <span>{t('sidebar.assistants')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname === '/playbooks'}
                  tooltip={t('sidebar.playbooks')}
                >
                  <Link
                    to="/playbooks"
                    className="flex w-full items-center gap-2"
                  >
                    <BookOpen className="shrink-0" />
                    <span>{t('sidebar.playbooks')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname === '/mcp-servers'}
                  tooltip={t('sidebar.extensions')}
                >
                  <Link
                    to="/mcp-servers"
                    className="flex w-full items-center gap-2"
                  >
                    <Blocks className="shrink-0" />
                    <span>{t('sidebar.extensions')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname.startsWith('/org')}
                  tooltip={t('sidebar.org')}
                >
                  <Link to="/org" className="flex w-full items-center gap-2">
                    <Network className="shrink-0" />
                    <span>{t('sidebar.org')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
              <SidebarMenuItem>
                <SidebarMenuButton
                  asChild
                  isActive={location.pathname === '/scheduled-tasks'}
                  tooltip={t('sidebar.scheduledTasks')}
                >
                  <Link
                    to="/scheduled-tasks"
                    className="flex w-full items-center gap-2"
                  >
                    <Clock className="shrink-0" />
                    <span>{t('sidebar.scheduledTasks')}</span>
                  </Link>
                </SidebarMenuButton>
              </SidebarMenuItem>
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>

        {/* Recent Sessions – only visible when sidebar is expanded */}
        {!isCollapsed && recentSessionList.length > 0 && (
          <SidebarGroup className="flex min-h-0 flex-1 flex-col">
            <SidebarGroupLabel className="mb-2 shrink-0 text-sm font-semibold uppercase tracking-wide">
              {t('sidebar.recentSessions')}
            </SidebarGroupLabel>
            <div className="min-h-0 flex-1 overflow-y-auto no-scrollbar">
              {/*
                rootRef must be a descendant of the overflow container —
                useInfiniteScroll's findScrollParent starts at parentElement.
              */}
              <div ref={recentSessionsRootRef}>
                <SidebarMenu>
                  {recentSessions.map(
                    ({
                      session,
                      nestingLevel,
                      hasExpandableChildren,
                      isExpanded,
                    }) => {
                      const isLoadingChildren = loadingChildrenParentIds.has(
                        session.id,
                      );

                      return (
                        <SidebarMenuItem key={session.id}>
                          <div
                            className={cn(
                              'flex w-full items-center gap-0.5',
                              nestingLevel > 0 && 'text-muted-foreground',
                            )}
                            style={{
                              paddingLeft: `${nestingLevel * 12}px`,
                            }}
                          >
                            {hasExpandableChildren ? (
                              <button
                                type="button"
                                className="inline-flex h-7 w-5 shrink-0 items-center justify-center rounded-sm text-muted-foreground hover:text-foreground"
                                aria-expanded={isExpanded}
                                aria-busy={isLoadingChildren}
                                aria-label={
                                  isLoadingChildren
                                    ? t(
                                        'sidebar.loadingSessionChildren',
                                        'Loading session children',
                                      )
                                    : isExpanded
                                      ? t(
                                          'sidebar.collapseSession',
                                          'Collapse session children',
                                        )
                                      : t(
                                          'sidebar.expandSession',
                                          'Expand session children',
                                        )
                                }
                                onClick={() => {
                                  handleToggleExpand(session.id);
                                }}
                              >
                                {isLoadingChildren ? (
                                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                                ) : isExpanded ? (
                                  <ChevronDown className="h-3.5 w-3.5" />
                                ) : (
                                  <ChevronRight className="h-3.5 w-3.5" />
                                )}
                              </button>
                            ) : (
                              <span
                                className="inline-block h-7 w-5 shrink-0"
                                aria-hidden="true"
                              />
                            )}
                            <SidebarSessionEntry
                              session={session}
                              isActive={
                                location.pathname === `/agent/${session.id}`
                              }
                            />
                          </div>
                        </SidebarMenuItem>
                      );
                    },
                  )}
                </SidebarMenu>
                <div ref={loadMoreSentinelRef} className="h-px w-full" />
                {hasMoreSessions ? (
                  <div className="px-2 py-2">
                    <button
                      type="button"
                      onClick={handleLoadMore}
                      disabled={isLoadingMoreSessions}
                      className={cn(
                        'flex w-full items-center justify-center gap-2 rounded-md px-2 py-1.5 text-xs text-muted-foreground',
                        'hover:bg-sidebar-accent hover:text-sidebar-accent-foreground',
                        'disabled:pointer-events-none disabled:opacity-50',
                      )}
                    >
                      {isLoadingMoreSessions ? (
                        <>
                          <Loader2 className="h-3.5 w-3.5 animate-spin" />
                          <span>
                            {t('sessionHistory.loadingMore', 'Loading more...')}
                          </span>
                        </>
                      ) : (
                        <span>{t('sessionHistory.loadMore', 'Load more')}</span>
                      )}
                    </button>
                  </div>
                ) : null}
              </div>
            </div>
          </SidebarGroup>
        )}

        {/* Scheduled – sessions owned by a global scheduled task (#3265),
            collapsed by default */}
        {!isCollapsed && scheduledSessionList.length > 0 && (
          <SidebarGroup className="shrink-0">
            <button
              type="button"
              onClick={() => {
                setScheduledGroupExpanded((previous) => !previous);
              }}
              aria-expanded={scheduledGroupExpanded}
              aria-label={
                scheduledGroupExpanded
                  ? t('sidebar.collapseScheduled', 'Collapse Scheduled group')
                  : t('sidebar.expandScheduled', 'Expand Scheduled group')
              }
              className="mb-2 flex w-full items-center gap-1 text-sm font-semibold uppercase tracking-wide text-foreground"
            >
              {scheduledGroupExpanded ? (
                <ChevronDown className="h-3.5 w-3.5 shrink-0" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5 shrink-0" />
              )}
              <span className="truncate">
                {t('sidebar.scheduled', 'Scheduled')}
              </span>
              <Badge variant="secondary" className="h-5 shrink-0 px-1.5">
                {scheduledSessionList.length}
              </Badge>
            </button>
            {scheduledGroupExpanded && (
              <SidebarGroupContent className="max-h-48 overflow-y-auto no-scrollbar">
                <SidebarMenu>
                  {scheduledSessionList.map((session) => (
                    <SidebarMenuItem key={session.id}>
                      <SidebarSessionEntry
                        session={session}
                        isActive={location.pathname === `/agent/${session.id}`}
                        scheduledTask={taskBySessionId.get(session.id)}
                      />
                    </SidebarMenuItem>
                  ))}
                </SidebarMenu>
              </SidebarGroupContent>
            )}
          </SidebarGroup>
        )}
      </SidebarContent>

      <SidebarFooter className="border-t p-2">
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton
              asChild
              tooltip={t('sidebar.settings')}
              className="transition-all duration-200"
              isActive={location.pathname === '/settings'}
            >
              <Link
                to="/settings"
                className="flex w-full items-center justify-between gap-2"
              >
                <div className="flex items-center gap-2 overflow-hidden">
                  <Settings className="shrink-0" />
                  {!isCollapsed && (
                    <span className="truncate">{t('sidebar.settings')}</span>
                  )}
                </div>

                {hasUpdate && isCollapsed && (
                  <span className="absolute left-4 top-2 h-2 w-2 rounded-full bg-destructive" />
                )}

                {!isCollapsed && (
                  <div className="flex items-center gap-2 shrink-0">
                    {hasUpdate && (
                      <span className="h-2 w-2 rounded-full bg-destructive animate-pulse" />
                    )}
                    <span className="text-[10px] font-mono text-muted-foreground bg-muted px-1.5 py-0.5 rounded-md border border-border/50">
                      v{__APP_VERSION__}
                    </span>
                  </div>
                )}
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
    </Sidebar>
  );
}
