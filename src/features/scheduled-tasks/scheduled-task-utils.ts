import type { TFunction } from 'i18next';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';
import { getDateTimeFormatter } from '@/lib/date-utils';
import { describeCron } from './components/ScheduleBuilder';

export function compareScheduledTasks(
  left: ScheduledTask,
  right: ScheduledTask,
) {
  if (left.enabled !== right.enabled) {
    return left.enabled ? -1 : 1;
  }

  if (left.nextRunAt === null && right.nextRunAt !== null) {
    return 1;
  }
  if (left.nextRunAt !== null && right.nextRunAt === null) {
    return -1;
  }
  if (left.nextRunAt !== null && right.nextRunAt !== null) {
    return left.nextRunAt - right.nextRunAt;
  }

  return left.name.localeCompare(right.name);
}

/**
 * Builds the shared tooltip for a session owned by a global scheduled task
 * (#3326): schedule, next run, and paused state. The sidebar passes the
 * session label; the session header omits it because the name is already
 * visible next to the icon.
 */
export function buildScheduledTaskTooltip(
  task: ScheduledTask,
  t: TFunction,
  label?: string,
): string {
  const parts: (string | null)[] = [
    label ?? null,
    `${t('scheduledTasks.schedule.summary', 'Schedule: ')}${describeCron(task.cronExpression, t)}`,
    task.nextRunAt
      ? t('scheduledTasks.nextRun', 'Next run: {{time}}', {
          time: getDateTimeFormatter().format(new Date(task.nextRunAt)),
        })
      : t('scheduledTasks.nextRunNone', '—'),
    task.enabled ? null : t('sidebar.scheduledPaused', 'Paused'),
  ];
  return parts.filter((part): part is string => part !== null).join(' · ');
}
