import { render, screen, fireEvent, act } from '@testing-library/react';
import type { ReactNode } from 'react';
import { SessionCard } from '../SessionCard';
import type { AgentSession } from '@/models/agent';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';
import { describe, it, expect, vi, afterEach } from 'vitest';
import '@testing-library/jest-dom';
import {
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
} from '@/lib/waiting-slot';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, defaultString: string, options?: Record<string, unknown>) => {
      if (key === 'sessionHistory.actions.deleteAria') {
        return `Delete session ${options?.name || ''}`;
      }
      if (key === 'sessionHistory.actions.deleteTooltip') {
        return 'Delete session';
      }
      return defaultString || key;
    },
  }),
}));

vi.mock('../SessionExportMenu', () => ({
  SessionExportMenu: () => (
    <button type="button" aria-label="Export session">
      Export
    </button>
  ),
}));

vi.mock('@/components/ui/tooltip', () => ({
  Tooltip: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipTrigger: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipContent: ({ children }: { children: ReactNode }) => (
    <div role="tooltip">{children}</div>
  ),
}));

// Mock ResizeObserver for Radix UI
global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const mockSession: AgentSession = {
  id: 'session-123',
  name: 'Test Session',
  status: 'idle',
  model: 'gpt-4',
  provider: 'openai',
  createdAt: new Date(),
  updatedAt: new Date(),
  assistant: undefined,
  executionMode: 'normal',
};

const scheduledTaskFixture: ScheduledTask = {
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
  nextRunAt: new Date('2026-12-10T09:00:00Z').getTime(),
  createdAt: 1,
  updatedAt: 1,
};

describe('SessionCard', () => {
  it('applies stronger card-level styling for error sessions', () => {
    const onResume = vi.fn();
    const onDelete = vi.fn();

    render(
      <SessionCard
        session={{ ...mockSession, status: 'error' }}
        onResume={onResume}
        onDelete={onDelete}
      />,
    );

    const card = screen.getByText('Test Session').closest('article');
    expect(card).not.toBeNull();
    expect(card).toHaveClass('bg-destructive/5');
    expect(card).toHaveClass('border-destructive/30');
    expect(
      screen.getByRole('button', { name: 'Export session' }),
    ).toBeInTheDocument();
  });

  it('shows the stored reason of an error session', () => {
    const reason = "Attach container 'dev-box' was not found";

    const { rerender } = render(
      <SessionCard
        session={{ ...mockSession, status: 'error', statusReason: reason }}
        onResume={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByText(reason)).toHaveAttribute('title', reason);

    rerender(
      <SessionCard
        session={{ ...mockSession, status: 'idle', statusReason: reason }}
        onResume={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.queryByText(reason)).not.toBeInTheDocument();
  });

  it('displays tooltip on delete button hover', async () => {
    const onResume = vi.fn();
    const onDelete = vi.fn();

    render(
      <SessionCard
        session={mockSession}
        onResume={onResume}
        onDelete={onDelete}
      />
    );

    const deleteButton = screen.getByLabelText(/Delete session Test Session/i);
    expect(deleteButton).toBeInTheDocument();

    // Radix Tooltip might need focus as well as hover
    act(() => {
      deleteButton.focus();
      fireEvent.mouseOver(deleteButton);
    });

    // We use getAllByText because Radix UI renders the text twice (once visible, once in a hidden span for a11y)
    // We just want to ensure at least one of them appears.
    const tooltipElements = await screen.findAllByText(/Delete session/);
    expect(tooltipElements.length).toBeGreaterThan(0);

    // Optional: check if one is visible
    // const visibleTooltip = tooltipElements.find(el => el.checkVisibility?.());
    // expect(visibleTooltip).toBeInTheDocument();
  });

  it('shows visible bookmark state affordances for bookmarked sessions', () => {
    const onResume = vi.fn();
    const onDelete = vi.fn();
    const onToggleBookmark = vi.fn();

    render(
      <SessionCard
        session={{ ...mockSession, isBookmarked: true }}
        onResume={onResume}
        onDelete={onDelete}
        onToggleBookmark={onToggleBookmark}
      />,
    );

    expect(screen.getAllByText('Bookmarked').length).toBeGreaterThan(0);

    fireEvent.click(screen.getByRole('button', { name: /Remove bookmark/i }));
    expect(onToggleBookmark).toHaveBeenCalledWith('session-123');
  });

  it('shows the scheduled marker with the shared tooltip when a task owns the session', () => {
    render(
      <SessionCard
        session={mockSession}
        onResume={vi.fn()}
        onDelete={vi.fn()}
        scheduledTask={scheduledTaskFixture}
      />,
    );

    const marker = screen.getByTestId('scheduled-session-marker');
    expect(marker).toBeInTheDocument();
    const icon = marker.querySelector('svg');
    expect(icon).not.toBeNull();
    expect(icon).toHaveClass('text-muted-foreground');
    expect(icon).not.toHaveClass('opacity-50');

    expect(screen.getByText(/Schedule:/)).toBeInTheDocument();
    expect(screen.getByText(/Next run:/)).toBeInTheDocument();
  });

  it('dims the scheduled marker and reports Paused for a disabled task', () => {
    render(
      <SessionCard
        session={mockSession}
        onResume={vi.fn()}
        onDelete={vi.fn()}
        scheduledTask={{ ...scheduledTaskFixture, enabled: false }}
      />,
    );

    const icon = screen
      .getByTestId('scheduled-session-marker')
      .querySelector('svg');
    expect(icon).toHaveClass('opacity-50');
    expect(screen.getByText(/Paused/)).toBeInTheDocument();
  });

  it('shows no scheduled marker for a session without an owning task', () => {
    render(
      <SessionCard
        session={mockSession}
        onResume={vi.fn()}
        onDelete={vi.fn()}
      />,
    );

    expect(screen.queryByTestId('scheduled-session-marker')).toBeNull();
    expect(screen.queryByText(/Schedule:/)).not.toBeInTheDocument();
  });
});

describe('SessionCard amber bookmark (#3408)', () => {
  it('shows the amber chip and a filled amber bookmark button when bookmarked', () => {
    render(
      <SessionCard
        session={{ ...mockSession, isBookmarked: true }}
        onResume={vi.fn()}
        onDelete={vi.fn()}
        onToggleBookmark={vi.fn()}
      />,
    );

    const chip = screen.getByTestId('session-history-bookmarked-chip');
    expect(chip).toHaveClass('text-warning');
    expect(chip.className).not.toContain('text-warning-foreground');

    const button = screen.getByRole('button', { name: /Remove bookmark/i });
    expect(button).toHaveClass('text-warning');
    expect(button.className).not.toContain('text-warning-foreground');
    expect(button.querySelector('svg')).toHaveClass('fill-current');
  });
});

describe('SessionCard queued badge (#3435)', () => {
  afterEach(() => {
    resetWaitingForSlotRegistry();
  });

  it('shows the queued badge while a stored-busy session waits for an active slot', () => {
    setWaitingForSlot('session-123', true);

    render(
      <SessionCard
        session={{ ...mockSession, status: 'busy' }}
        onResume={vi.fn()}
        onDelete={vi.fn()}
      />,
    );

    expect(screen.getByText('Queued')).toBeInTheDocument();
    expect(screen.queryByText('Active')).not.toBeInTheDocument();
  });

  it('returns to the active badge after the waiting flag clears', () => {
    setWaitingForSlot('session-123', true);

    render(
      <SessionCard
        session={{ ...mockSession, status: 'busy' }}
        onResume={vi.fn()}
        onDelete={vi.fn()}
      />,
    );
    expect(screen.getByText('Queued')).toBeInTheDocument();

    act(() => {
      setWaitingForSlot('session-123', false);
    });

    expect(screen.getByText('Active')).toBeInTheDocument();
    expect(screen.queryByText('Queued')).not.toBeInTheDocument();
  });
});
