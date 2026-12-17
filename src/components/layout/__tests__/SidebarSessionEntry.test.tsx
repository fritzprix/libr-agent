import { act, render, screen } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { SidebarProvider } from '@/components/ui/sidebar';
import type { AgentSession } from '@/models/agent';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';
import {
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
} from '@/lib/waiting-slot';
import { SidebarSessionEntry } from '../SidebarSessionEntry';

vi.mock('@/hooks/use-mobile', () => ({ useIsMobile: () => false }));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultValue?: string,
      options?: Record<string, string>,
    ) => {
      const text = typeof defaultValue === 'string' ? defaultValue : key;
      return text.replace(
        /\{\{(\w+)\}\}/g,
        (_match, name: string) => options?.[name] ?? '',
      );
    },
  }),
}));

function createSession(overrides: Partial<AgentSession> = {}): AgentSession {
  return {
    id: 'session-1234567890',
    name: 'Quarterly report',
    status: 'idle',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: new Date('2026-03-20T00:00:00Z'),
    updatedAt: new Date('2026-03-20T00:00:00Z'),
    executionMode: 'normal',
    ...overrides,
  };
}

function renderEntry(session: AgentSession, scheduledTask?: ScheduledTask) {
  return render(
    <MemoryRouter>
      <SidebarProvider>
        <SidebarSessionEntry
          session={session}
          isActive={false}
          scheduledTask={scheduledTask}
        />
      </SidebarProvider>
    </MemoryRouter>,
  );
}

function createScheduledTask(
  overrides: Partial<ScheduledTask> = {},
): ScheduledTask {
  return {
    id: 'task-1',
    name: 'Quarterly report',
    cronExpression: '0 9 * * 1',
    scheduleTimezone: 'local',
    assistantId: 'assistant-1',
    message: 'Run',
    executionMode: 'normal',
    createdBySessionId: null,
    sessionId: 'session-1234567890',
    taskCategory: 'GLOBAL',
    workspaceOverride: null,
    resetPlanningState: false,
    enabled: true,
    lastRunAt: null,
    nextRunAt: new Date('2026-12-07T09:00:00Z').getTime(),
    createdAt: 1,
    updatedAt: 1,
    ...overrides,
  };
}

describe('SidebarSessionEntry', () => {
  afterEach(() => {
    resetWaitingForSlotRegistry();
  });

  it('links to the session when it is not open elsewhere', () => {
    renderEntry(createSession());

    const link = screen.getByRole('link');
    expect(link).toHaveAttribute('href', '/agent/session-1234567890');
    expect(screen.queryByText('Open elsewhere')).not.toBeInTheDocument();
  });

  it('shows the badge and refuses entry when the session is open elsewhere', () => {
    renderEntry(createSession({ openElsewhere: true }));

    expect(screen.queryByRole('link')).not.toBeInTheDocument();
    expect(screen.getByText('Open elsewhere')).toBeInTheDocument();
    const button = screen.getByRole('button', {
      name: 'Session Quarterly report is open in another process',
    });
    expect(button).toBeDisabled();
  });

  it('shows a monochrome calendar icon next to the status dot for a task-owned session', () => {
    const { container } = renderEntry(
      createSession(),
      createScheduledTask(),
    );

    const icon = container.querySelector('.lucide-calendar-clock');
    expect(icon).toBeInTheDocument();
    expect(icon).toHaveClass('text-muted-foreground');
    expect(icon).not.toHaveClass('opacity-50');
    // #3326: the status dot stays visible next to the icon so busy, queued,
    // and error states are never hidden by the scheduled marker.
    expect(container.querySelector('.lucide-circle')).toBeInTheDocument();
  });

  it('dims the calendar icon when the task is paused', () => {
    const { container } = renderEntry(
      createSession(),
      createScheduledTask({ enabled: false }),
    );

    const icon = container.querySelector('.lucide-calendar-clock');
    expect(icon).toBeInTheDocument();
    expect(icon).toHaveClass('opacity-50');
  });

  it('keeps the status dot for sessions without a scheduled task', () => {
    const { container } = renderEntry(createSession());

    expect(
      container.querySelector('.lucide-calendar-clock'),
    ).not.toBeInTheDocument();
    expect(container.querySelector('.lucide-circle')).toBeInTheDocument();
  });

  // #3435: display-only queued state for the sidebar dot — the stored
  // status stays busy, only the dot changes while the wait runs.
  it('shows the queued dot while a stored-busy session waits for an active slot', () => {
    const { container } = renderEntry(createSession({ status: 'busy' }));
    expect(container.querySelector('.lucide-circle')).toHaveClass(
      'fill-primary',
    );

    act(() => {
      setWaitingForSlot('session-1234567890', true);
    });
    const waitingDot = container.querySelector('.lucide-circle');
    expect(waitingDot).toHaveClass('fill-warning');
    expect(waitingDot).toHaveClass('animate-pulse');
    expect(waitingDot).not.toHaveClass('fill-primary');

    act(() => {
      setWaitingForSlot('session-1234567890', false);
    });
    expect(container.querySelector('.lucide-circle')).toHaveClass(
      'fill-primary',
    );
  });

  it('keeps the entry a live link while the waiting flag is set', () => {
    setWaitingForSlot('session-1234567890', true);

    renderEntry(createSession({ status: 'busy' }));

    // The stored status stays busy: the entry is still actionable and
    // never picks up the openElsewhere refusal.
    expect(screen.getByRole('link')).toHaveAttribute(
      'href',
      '/agent/session-1234567890',
    );
    expect(screen.queryByText('Open elsewhere')).not.toBeInTheDocument();
  });

  // #3522: the list badge is the only hint that a session's tools differ
  // from its assistant while the chat is not open.
  it('shows the tool override indicator only when an override is active', () => {
    const { unmount } = renderEntry(
      createSession({ toolOverrideActive: false }),
    );
    expect(
      screen.queryByTestId('sidebar-tool-override-indicator'),
    ).not.toBeInTheDocument();
    unmount();

    renderEntry(createSession({ toolOverrideActive: true }));
    expect(
      screen.getByTestId('sidebar-tool-override-indicator'),
    ).toBeInTheDocument();
  });
});
