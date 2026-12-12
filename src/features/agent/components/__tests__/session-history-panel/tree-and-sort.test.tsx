// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  getRenderedSessionIds,
  resetSessionHistoryHarness,
} from './harness';
import { fireEvent, render, screen } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import type { AgentSession } from '@/models/agent';
import { beforeEach, describe, expect, it } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel tree and sort', () => {
  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  it('correctly calculates descendant counts for a session tree', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child1', 'Child 1', { parentSessionId: 'root' }),
      createSession('child2', 'Child 2', { parentSessionId: 'root' }),
      createSession('grandchild1', 'Grandchild 1', {
        parentSessionId: 'child2',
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

    expect(screen.getByTestId('descendants-root')).toHaveTextContent('3');
  });

  it('shows only root sessions before expansion', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child', 'Child', { parentSessionId: 'root' }),
      createSession('grandchild', 'Grandchild', { parentSessionId: 'child' }),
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

    expect(screen.getByTestId('session-card-root')).toBeInTheDocument();
    expect(screen.getByTestId('session-card-other-root')).toBeInTheDocument();
    expect(screen.queryByTestId('session-card-child')).not.toBeInTheDocument();
    expect(
      screen.queryByTestId('session-card-grandchild'),
    ).not.toBeInTheDocument();
  });

  it('applies row-level indentation for expanded child sessions', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child', 'Child', { parentSessionId: 'root' }),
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

    fireEvent.click(screen.getByRole('button', { name: 'Expand' }));

    const rootRow = screen.getByTestId('session-card-root').closest('[role="listitem"]');
    const childRow = screen.getByTestId('session-card-child').closest('[role="listitem"]');

    expect(rootRow).not.toHaveStyle({ paddingLeft: '18px' });
    expect(childRow).toHaveStyle({ paddingLeft: '18px' });
    expect(childRow?.firstElementChild).toHaveClass('border-l', 'pl-3');
  });

  it('sorts root sessions by latest activity descending by default', () => {
    const sessions: AgentSession[] = [
      createSession('older', 'Older Session', {
        updatedAt: new Date('2026-03-18T00:00:00Z'),
      }),
      createSession('newest', 'Newest Session', {
        updatedAt: new Date('2026-03-21T00:00:00Z'),
      }),
      createSession('middle', 'Middle Session', {
        updatedAt: new Date('2026-03-20T00:00:00Z'),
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

    expect(getRenderedSessionIds()).toEqual(['newest', 'middle', 'older']);
  });

  it('prioritizes lastMessageAt over updatedAt for latest activity sorting', () => {
    const sessions: AgentSession[] = [
      createSession('metadata-only', 'Metadata Only', {
        updatedAt: new Date('2026-03-21T00:00:00Z'),
      }),
      createSession('recent-message', 'Recent Message', {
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

    expect(getRenderedSessionIds()).toEqual(['recent-message', 'metadata-only']);
  });

  it('toggles the session sort direction', () => {
    const sessions: AgentSession[] = [
      createSession('older', 'Older Session', {
        updatedAt: new Date('2026-03-18T00:00:00Z'),
      }),
      createSession('newest', 'Newest Session', {
        updatedAt: new Date('2026-03-21T00:00:00Z'),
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

    fireEvent.click(screen.getByRole('button', { name: 'Sort ascending' }));

    expect(getRenderedSessionIds()).toEqual(['older', 'newest']);
    expect(
      screen.getByRole('button', { name: 'Sort descending' }),
    ).toBeInTheDocument();
  });

  it('sorts sessions by name when the sort key changes', () => {
    const sessions: AgentSession[] = [
      createSession('zebra', 'Zebra'),
      createSession('apple', 'Apple'),
      createSession('mango', 'Mango'),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        initialSortKey="name"
        initialSortDirection="asc"
      />,
    );

    expect(getRenderedSessionIds()).toEqual(['apple', 'mango', 'zebra']);
  });

  it('renders the session list with list semantics', () => {
    render(
      <SessionHistoryPanel
        sessions={[createSession('root', 'Root')]}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    const sessionList = screen.getByRole('list');
    expect(sessionList).toHaveAttribute('aria-labelledby', 'session-heading');
    expect(screen.getAllByRole('listitem')).not.toHaveLength(0);
  });

  it('expands child sessions when the root is toggled', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child', 'Child', { parentSessionId: 'root' }),
      createSession('grandchild', 'Grandchild', { parentSessionId: 'child' }),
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

    fireEvent.click(screen.getByRole('button', { name: 'Expand' }));

    expect(screen.getByTestId('session-card-child')).toBeInTheDocument();
    expect(
      screen.queryByTestId('session-card-grandchild'),
    ).not.toBeInTheDocument();
  });

  it('shows expand for busy parent when idle children are filtered out', () => {
    const sessions: AgentSession[] = [
      createSession('parent', 'Parent', { status: 'busy' }),
      createSession('child-1', 'Child 1', {
        parentSessionId: 'parent',
        status: 'idle',
      }),
      createSession('child-2', 'Child 2', {
        parentSessionId: 'parent',
        status: 'idle',
      }),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="busy"
        searchQuery=""
      />,
    );

    expect(
      screen.getByRole('button', { name: 'Expand' }),
    ).toBeInTheDocument();
    expect(screen.getByTestId('hidden-children-parent')).toHaveTextContent(
      '2',
    );
    expect(screen.queryByTestId('session-card-child-1')).not.toBeInTheDocument();
  });

  it('keeps lineage roots visible when a descendant matches the status filter', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root', { status: 'idle' }),
      createSession('child', 'Child', {
        parentSessionId: 'root',
        status: 'error',
      }),
    ];

    render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="error"
        searchQuery=""
      />,
    );

    expect(screen.getByTestId('session-card-root')).toBeInTheDocument();
    expect(screen.getByTestId('session-card-child')).toBeInTheDocument();
  });

  it('resets collapsed auto-expanded lineage state when the filter context changes', () => {
    const sessions: AgentSession[] = [
      createSession('root', 'Root'),
      createSession('child-alpha', 'Alpha child', {
        parentSessionId: 'root',
      }),
      createSession('child-beta', 'Beta child', {
        parentSessionId: 'root',
      }),
    ];

    const { rerender } = render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery="alpha"
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Collapse' }));

    expect(
      screen.queryByTestId('session-card-child-alpha'),
    ).not.toBeInTheDocument();

    rerender(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery="beta"
      />,
    );

    expect(screen.getByTestId('session-card-root')).toBeInTheDocument();
    expect(screen.getByTestId('session-card-child-beta')).toBeInTheDocument();
  });
});