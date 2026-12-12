// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  resetSessionHistoryHarness,
  scheduledTasksState,
} from './harness';
import { fireEvent, render, screen } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import type { AgentSession } from '@/models/agent';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel bookmarks and scheduled sessions', () => {
  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  it('passes the owning global task to task-owned session cards only', () => {
    scheduledTasksState.tasks = [
      {
        id: 'task-1',
        name: 'Daily report',
        cronExpression: '0 9 * * *',
        scheduleTimezone: 'local',
        assistantId: 'assistant-1',
        message: 'Run',
        executionMode: 'normal',
        createdBySessionId: null,
        sessionId: 'root',
        taskCategory: 'GLOBAL',
        workspaceOverride: null,
        resetPlanningState: false,
        enabled: true,
        lastRunAt: null,
        nextRunAt: new Date('2026-12-10T09:00:00Z').getTime(),
        createdAt: 1,
        updatedAt: 1,
      },
    ];

    render(
      <SessionHistoryPanel
        sessions={[
          createSession('root', 'Root'),
          createSession('plain', 'Plain'),
        ]}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    const marker = screen.getByTestId('scheduled-marker-root');
    expect(marker).toBeInTheDocument();
    expect(marker).toHaveAttribute('data-scheduled-task', 'task-1');
    expect(screen.getByTestId('session-card-plain')).toBeInTheDocument();
    expect(
      screen.queryByTestId('scheduled-marker-plain'),
    ).not.toBeInTheDocument();
  });

  it('renders bookmarked sessions in a dedicated top section', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child', 'Child', {
        parentSessionId: 'root',
        isBookmarked: true,
      }),
    ];
    const onResume = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        onResume={onResume}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    expect(screen.getByText('Bookmarked Sessions')).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole('button', { name: 'Open bookmarked session Child' }),
    );
    expect(onResume).toHaveBeenCalledWith('child');
  });

  it('allows removing a bookmark directly from the top section', () => {
    const sessions: AgentSession[] = [
      createSession('bookmarked', 'Bookmarked Session', { isBookmarked: true }),
    ];
    const onToggleBookmark = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        onToggleBookmark={onToggleBookmark}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Remove bookmark' }));
    expect(onToggleBookmark).toHaveBeenCalledWith('bookmarked');
  });

  it('shows overflow count when bookmarks exceed the featured shortcut cap', () => {
    const sessions: AgentSession[] = [
      createSession('s1', 'Session 1', {
        isBookmarked: true,
      }),
      createSession('s2', 'Session 2', { isBookmarked: true }),
      createSession('s3', 'Session 3', { isBookmarked: true }),
      createSession('s4', 'Session 4', { isBookmarked: true }),
      createSession('s5', 'Session 5', { isBookmarked: true }),
      createSession('s6', 'Session 6', { isBookmarked: true }),
      createSession('s7', 'Session 7', { isBookmarked: true }),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    expect(screen.getByText('+1 more bookmarked sessions')).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Browse all bookmarked sessions' }),
    ).toBeInTheDocument();
  });

  it('sorts bookmarked preview sessions by latest message activity', () => {
    const sessions: AgentSession[] = [
      createSession('metadata-bookmark', 'Metadata Bookmark', {
        isBookmarked: true,
        updatedAt: new Date('2026-03-21T00:00:00Z'),
      }),
      createSession('message-bookmark', 'Message Bookmark', {
        isBookmarked: true,
        updatedAt: new Date('2026-03-20T00:00:00Z'),
        lastMessageAt: new Date('2026-03-22T00:00:00Z'),
      }),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    const bookmarkedButtons = screen.getAllByRole('button', {
      name: /Open bookmarked session /,
    });

    expect(bookmarkedButtons[0]).toHaveAccessibleName(
      'Open bookmarked session Message Bookmark',
    );
    expect(bookmarkedButtons[1]).toHaveAccessibleName(
      'Open bookmarked session Metadata Bookmark',
    );
  });

  it('can focus the main history list on bookmarked sessions', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('bookmarked-child', 'Bookmarked Child', {
        parentSessionId: 'root',
        isBookmarked: true,
      }),
      createSession('other-root', 'Other Root'),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Bookmarked' }));

    expect(screen.getByText('Showing bookmarked sessions')).toBeInTheDocument();
    expect(screen.getByTestId('session-card-root')).toBeInTheDocument();
    expect(
      screen.getByTestId('session-card-bookmarked-child'),
    ).toBeInTheDocument();
    expect(screen.queryByTestId('session-card-other-root')).not.toBeInTheDocument();
  });

  it('supports controlled showBookmarkedOnly prop', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('bookmarked-child', 'Bookmarked Child', {
        parentSessionId: 'root',
        isBookmarked: true,
      }),
    ];

    const { rerender } = render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={true}
      />,
    );

    expect(screen.getByText('Showing bookmarked sessions')).toBeInTheDocument();

    rerender(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={false}
      />,
    );

    expect(screen.queryByText('Showing bookmarked sessions')).not.toBeInTheDocument();
  });

  it('triggers onShowBookmarkedOnlyChange callback when clicked', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('bookmarked-child', 'Bookmarked Child', {
        parentSessionId: 'root',
        isBookmarked: true,
      }),
    ];
    const onShowBookmarkedOnlyChange = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={false}
        onShowBookmarkedOnlyChange={onShowBookmarkedOnlyChange}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Bookmarked' }));

    expect(onShowBookmarkedOnlyChange).toHaveBeenCalledWith(true);
  });

  it('shows the scheduled empty state with a clear-filter action', () => {
    const onShowScheduledOnlyChange = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={[]}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showScheduledOnly={true}
        onShowScheduledOnlyChange={onShowScheduledOnlyChange}
      />,
    );

    expect(screen.getByText('No scheduled sessions')).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('button', { name: 'Show all sessions' }),
    );

    expect(onShowScheduledOnlyChange).toHaveBeenCalledWith(false);
  });
});