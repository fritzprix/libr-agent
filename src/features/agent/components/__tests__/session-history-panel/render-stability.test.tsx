// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  resetSessionHistoryHarness,
  sessionCardRenderSpy,
} from './harness';
import { render, screen } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import type { AgentSession } from '@/models/agent';
import { beforeEach, describe, expect, it } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel SessionCard re-render stability', () => {
  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  it('does not re-render unaffected SessionCards when panel re-renders with stable card props', () => {
    const sessions: AgentSession[] = [
      createSession('s1', 'Session 1'),
      createSession('s2', 'Session 2'),
    ];

    const { rerender } = render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={false}
      />,
    );

    // Initial render: each card rendered once
    const s1InitialCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's1',
    ).length;
    const s2InitialCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's2',
    ).length;
    expect(s1InitialCount).toBe(1);
    expect(s2InitialCount).toBe(1);

    // Re-render the panel with the same sessions and a non-affecting search query prop update that still matches both cards
    rerender(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery="Session"
        showBookmarkedOnly={false}
      />,
    );

    // Cards must remain mounted and visible in the document
    expect(screen.getByTestId('session-card-s1')).toBeInTheDocument();
    expect(screen.getByTestId('session-card-s2')).toBeInTheDocument();

    // Unaffected cards must NOT re-render because SessionCard is memoized and
    // callbacks like onToggleExpand and onLineageSelect have stable references
    const s1AfterCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's1',
    ).length;
    const s2AfterCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's2',
    ).length;

    expect(s1AfterCount).toBe(s1InitialCount);
    expect(s2AfterCount).toBe(s2InitialCount);
  });

  it('does not re-render unaffected SessionCards when sessions array reference changes but items are identical', () => {
    const sessions: AgentSession[] = [
      createSession('s1', 'Session 1'),
      createSession('s2', 'Session 2'),
    ];

    const { rerender } = render(
      <SessionHistoryPanel
        sessions={sessions}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={false}
      />,
    );

    const s1InitialCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's1',
    ).length;
    const s2InitialCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's2',
    ).length;
    expect(s1InitialCount).toBe(1);
    expect(s2InitialCount).toBe(1);

    // Re-render with new array reference containing identical session objects
    rerender(
      <SessionHistoryPanel
        sessions={[...sessions]}
        isLoading={false}
        {...defaultProps}
        activeStatusFilter="all"
        searchQuery=""
        showBookmarkedOnly={false}
      />,
    );

    // descendantStatusCounts structural sharing preserves object identity across unchanged sessions
    const s1AfterCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's1',
    ).length;
    const s2AfterCount = sessionCardRenderSpy.mock.calls.filter(
      ([id]) => id === 's2',
    ).length;

    expect(s1AfterCount).toBe(s1InitialCount);
    expect(s2AfterCount).toBe(s2InitialCount);
  });
});