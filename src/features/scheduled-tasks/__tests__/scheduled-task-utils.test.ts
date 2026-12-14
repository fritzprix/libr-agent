import { describe, expect, it } from 'vitest';
import type { TFunction } from 'i18next';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';
import { buildScheduledTaskTooltip } from '../scheduled-task-utils';

const FIXTURES: Record<string, string> = {
  'scheduledTasks.schedule.describe.daily': 'Daily at {{time}}',
};

function createT(): TFunction {
  const t = (
    key: string,
    arg1?: unknown,
    arg2?: Record<string, unknown>,
  ): string => {
    const isStringDefault = typeof arg1 === 'string';
    const template = isStringDefault ? arg1 : (FIXTURES[key] ?? key);
    const options = isStringDefault
      ? arg2
      : ((arg1 as Record<string, unknown> | undefined) ?? arg2);
    const fallback =
      typeof options?.defaultValue === 'string'
        ? options.defaultValue
        : undefined;
    const text = fallback ?? template;
    return text.replace(/\{\{(\w+)\}\}/g, (match, name: string) => {
      const value = options?.[name];
      return value === undefined ? match : String(value);
    });
  };
  return t as unknown as TFunction;
}

function createTask(overrides: Partial<ScheduledTask> = {}): ScheduledTask {
  return {
    id: 'task-1',
    name: 'Daily report',
    cronExpression: '0 9 * * *',
    scheduleTimezone: 'local',
    assistantId: 'assistant-1',
    message: 'Run',
    executionMode: 'normal',
    createdBySessionId: null,
    sessionId: 'session-123',
    taskCategory: 'GLOBAL',
    workspaceOverride: null,
    resetPlanningState: false,
    enabled: true,
    lastRunAt: null,
    nextRunAt: null,
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

describe('buildScheduledTaskTooltip', () => {
  it('joins label, schedule, and next-run parts', () => {
    const tooltip = buildScheduledTaskTooltip(
      createTask(),
      createT(),
      'Daily report',
    );

    expect(tooltip).toBe('Daily report · Schedule: Daily at 09:00 · —');
  });

  it('omits the label when the caller does not pass one', () => {
    const tooltip = buildScheduledTaskTooltip(createTask(), createT());

    expect(tooltip).toBe('Schedule: Daily at 09:00 · —');
  });

  it('appends the paused state for a disabled task', () => {
    const tooltip = buildScheduledTaskTooltip(
      createTask({ enabled: false }),
      createT(),
    );

    expect(tooltip).toBe('Schedule: Daily at 09:00 · — · Paused');
  });

  it('formats the next run time when present', () => {
    const tooltip = buildScheduledTaskTooltip(
      createTask({ nextRunAt: new Date('2026-12-10T09:00:00Z').getTime() }),
      createT(),
    );

    expect(tooltip).toContain('Next run: ');
    expect(tooltip).not.toContain('—');
  });
});