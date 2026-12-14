// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  resetSessionHistoryHarness,
} from './harness';
import { render, screen, within } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import type { AgentSession } from '@/models/agent';
import { beforeEach, describe, expect, it } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel header counts', () => {
  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  it('shows the visible / total count in the header and labels without counts in the controls', () => {
    const sessions: AgentSession[] = [
      createSession('s-1', 'Session One', { isBookmarked: true }),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        totalSessionCount={34}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    // Header: the visible number uses the normal text color, the
    // " / total" part uses the muted color. Scope to the header block so
    // counts elsewhere on the page do not collide.
    const headerBlock = screen.getByRole('heading', { level: 1 }).parentElement!;
    expect(within(headerBlock).getByText('1')).toHaveClass('text-foreground');
    expect(within(headerBlock).getByText('/ 34')).toHaveClass(
      'text-muted-foreground',
    );

    // Controls: labels only, without counts.
    const bookmarkedButton = screen.getByRole('button', {
      name: 'Bookmarked',
    });
    expect(bookmarkedButton).not.toHaveTextContent(/\(\d+\)/);
    expect(screen.getByText('All statuses')).toBeInTheDocument();
  });

  it('shows only the visible count in the header while the total is not loaded', () => {
    const sessions: AgentSession[] = [createSession('s-1', 'Session One')];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    const headerBlock = screen.getByRole('heading', { level: 1 }).parentElement!;
    expect(within(headerBlock).getByText('1')).toHaveClass('text-foreground');
    expect(headerBlock.textContent).not.toContain('/');
  });
});