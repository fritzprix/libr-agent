// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  resetSessionHistoryHarness,
} from './harness';
import { fireEvent, render, screen } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import type { AgentSession } from '@/models/agent';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel segmented filters (#3408)', () => {
  const sessions: AgentSession[] = [
    createSession('root', 'Root'),
    createSession('bookmarked-child', 'Bookmarked Child', {
      parentSessionId: 'root',
      isBookmarked: true,
    }),
  ];

  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  function renderFilters(
    showBookmarkedOnly?: boolean,
    showScheduledOnly?: boolean,
  ) {
    return render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={showBookmarkedOnly}
        showScheduledOnly={showScheduledOnly}
      />,
    );
  }

  function pressed(name: string): string {
    return screen
      .getByRole('button', { name })
      .getAttribute('aria-pressed') as string;
  }

  it('shows All pressed when no filter is on', () => {
    renderFilters();

    expect(pressed('All')).toBe('true');
    expect(pressed('Bookmarked')).toBe('false');
    expect(pressed('Scheduled')).toBe('false');
  });

  it('toggles only the bookmarked filter and back', () => {
    renderFilters();

    fireEvent.click(screen.getByRole('button', { name: 'Bookmarked' }));
    expect(pressed('Bookmarked')).toBe('true');
    expect(pressed('All')).toBe('false');
    expect(pressed('Scheduled')).toBe('false');

    fireEvent.click(screen.getByRole('button', { name: 'Bookmarked' }));
    expect(pressed('Bookmarked')).toBe('false');
    expect(pressed('All')).toBe('true');
  });

  it('shows both Bookmarked and Scheduled pressed with All off', () => {
    renderFilters(true, true);

    expect(pressed('Bookmarked')).toBe('true');
    expect(pressed('Scheduled')).toBe('true');
    expect(pressed('All')).toBe('false');
  });

  it('All turns both filters off through the controlled callbacks', () => {
    const onShowBookmarkedOnlyChange = vi.fn();
    const onShowScheduledOnlyChange = vi.fn();
    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={true}
        showScheduledOnly={true}
        onShowBookmarkedOnlyChange={onShowBookmarkedOnlyChange}
        onShowScheduledOnlyChange={onShowScheduledOnlyChange}
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'All' }));

    expect(onShowBookmarkedOnlyChange).toHaveBeenCalledWith(false);
    expect(onShowScheduledOnlyChange).toHaveBeenCalledWith(false);
  });

  it('renders every segment as a native button', () => {
    renderFilters();

    for (const name of ['All', 'Bookmarked', 'Scheduled']) {
      expect(screen.getByRole('button', { name }).tagName).toBe('BUTTON');
    }
  });
});