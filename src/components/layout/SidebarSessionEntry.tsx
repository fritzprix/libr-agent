import {
  BookmarkCheck,
  CalendarClock,
  Circle,
  Eye,
  GitBranch,
  Wrench,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { Link } from 'react-router-dom';
import { Badge } from '../ui/badge';
import { SidebarMenuButton } from '../ui/sidebar';
import type { AgentSession } from '@/models/agent';
import { buildScheduledTaskTooltip } from '@/features/scheduled-tasks/scheduled-task-utils';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';
import {
  deriveSessionDisplayStatus,
  useWaitingForSlot,
} from '@/lib/waiting-slot';

/** Maps session status to a semantically meaningful dot */
export function StatusDot({ status }: { status: string }) {
  if (status === 'busy') {
    // Pulsing to signal active work
    return (
      <Circle
        size={8}
        className="fill-primary text-primary flex-shrink-0 animate-pulse"
      />
    );
  }
  if (status === 'queued') {
    return (
      <Circle
        size={8}
        className="fill-warning text-warning flex-shrink-0 animate-pulse"
      />
    );
  }
  if (status === 'error') {
    return (
      <Circle
        size={8}
        className="fill-destructive text-destructive flex-shrink-0"
      />
    );
  }
  // idle and paused: dimmed — just resting
  return (
    <Circle
      size={8}
      className="fill-muted-foreground text-muted-foreground flex-shrink-0 opacity-40"
    />
  );
}

interface SidebarSessionEntryProps {
  session: AgentSession;
  isActive: boolean;
  /** Set when this session is owned by a global scheduled task (#3265). */
  scheduledTask?: ScheduledTask;
}

/**
 * One Recent Sessions entry. A session owned by another frontend process
 * (#2759) is shown with an "Open elsewhere" badge and is not a link: the
 * backend refuses entry, so the sidebar must not offer it. A session owned by
 * a scheduled task (#3265, one list since #3326) keeps its status dot and adds
 * a monochrome CalendarClock icon plus a tooltip with the schedule, next run,
 * and paused state.
 */
export function SidebarSessionEntry({
  session,
  isActive,
  scheduledTask,
}: SidebarSessionEntryProps) {
  const { t } = useTranslation();
  // #3435: display-only queued state — a stored-busy session waiting for an
  // active slot shows the queued dot. The stored status (and the
  // openElsewhere guard below) stays busy.
  const waitingForSlot = useWaitingForSlot(session.id);
  const displayStatus = deriveSessionDisplayStatus(
    session.status,
    waitingForSlot,
  );
  const label =
    session.name || `${t('sidebar.session')} ${session.id.slice(0, 8)}`;

  if (session.openElsewhere) {
    return (
      <SidebarMenuButton
        disabled
        aria-label={t(
          'sessionHistory.actions.openElsewhereAria',
          'Session {{name}} is open in another process',
          { name: label },
        )}
        className="min-w-0 flex-1"
      >
        <StatusDot status={displayStatus} />
        <span className="truncate text-xs">{label}</span>
        <Badge
          variant="outline"
          className="h-5 shrink-0 gap-1 px-1.5 text-[10px] text-muted-foreground"
        >
          <Eye className="h-3 w-3" aria-hidden="true" />
          {t('sessionHistory.card.openElsewhere', 'Open elsewhere')}
        </Badge>
      </SidebarMenuButton>
    );
  }

  const tooltip = scheduledTask
    ? buildScheduledTaskTooltip(scheduledTask, t, label)
    : label;

  return (
    <SidebarMenuButton
      asChild
      isActive={isActive}
      tooltip={tooltip}
      className="min-w-0 flex-1"
    >
      <Link
        to={`/agent/${session.id}`}
        className="flex min-w-0 items-center gap-2"
      >
        <span className="flex shrink-0 items-center gap-1">
          <StatusDot status={displayStatus} />
          {scheduledTask ? (
            <CalendarClock
              className={`h-3.5 w-3.5 text-muted-foreground${scheduledTask.enabled ? '' : ' opacity-50'}`}
              aria-hidden="true"
            />
          ) : null}
        </span>
        <span className="truncate text-xs">{label}</span>
        {session.forkedFrom && (
          <Badge
            variant="outline"
            className="h-5 shrink-0 gap-1 px-1.5 text-[10px] text-muted-foreground"
            title={t(
              'sessionHistory.card.forkedFrom',
              'Forked from session {{id}}',
              { id: session.forkedFrom },
            )}
          >
            <GitBranch className="h-3 w-3" aria-hidden="true" />
            {t('sessionHistory.card.forked', 'Forked')}
          </Badge>
        )}
        {session.toolOverrideActive && (
          <Wrench
            data-testid="sidebar-tool-override-indicator"
            className="h-3.5 w-3.5 shrink-0 text-primary"
            aria-label={t(
              'agent.toolOverride.indicatorTooltip',
              "This session's tools differ from the assistant configuration.",
            )}
          >
            <title>
              {t(
                'agent.toolOverride.indicatorTooltip',
                "This session's tools differ from the assistant configuration.",
              )}
            </title>
          </Wrench>
        )}
        {session.isBookmarked && (
          <BookmarkCheck className="h-3.5 w-3.5 shrink-0 text-warning" />
        )}
      </Link>
    </SidebarMenuButton>
  );
}
