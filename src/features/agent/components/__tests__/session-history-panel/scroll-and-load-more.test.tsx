// The harness registers the vi.mock factories and DOM shims; importing it
// first keeps the mocks in place before SessionHistoryPanel's module graph
// is evaluated (#3436).
import {
  createSession,
  defaultProps,
  flushAnimationFrames,
  mockElementRect,
  resetSessionHistoryHarness,
} from './harness';
import { fireEvent, render, screen } from '@testing-library/react';
import { SessionHistoryPanel } from '../../SessionHistoryPanel';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom';

describe('SessionHistoryPanel infinite scroll and load more', () => {
  beforeEach(() => {
    resetSessionHistoryHarness();
  });

  it('loads more sessions when the load more button is pressed', () => {
    const onLoadMore = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={[createSession('root', 'Root')]}
        isLoading={false}
        {...defaultProps}
        hasMoreSessions
        onLoadMore={onLoadMore}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Load more' }));

    expect(onLoadMore).toHaveBeenCalledTimes(1);
  });

  it('does not load more sessions while a page is already loading', () => {
    const onLoadMore = vi.fn();

    render(
      <SessionHistoryPanel
        sessions={[createSession('root', 'Root')]}
        isLoading={false}
        {...defaultProps}
        hasMoreSessions
        isLoadingMoreSessions
        onLoadMore={onLoadMore}
        activeStatusFilter="all"
        searchQuery=""
      />,
    );

    fireEvent.click(screen.getByRole('button', { name: 'Loading more...' }));

    expect(onLoadMore).not.toHaveBeenCalled();
  });

  it('loads more sessions when the sentinel approaches the nearest scrollable parent', () => {
    const onLoadMore = vi.fn();

    const { container } = render(
      <div data-testid="scroll-parent" style={{ overflowY: 'auto' }}>
        <SessionHistoryPanel
          sessions={[createSession('root', 'Root')]}
          isLoading={false}
          {...defaultProps}
          hasMoreSessions
          onLoadMore={onLoadMore}
          activeStatusFilter="all"
          searchQuery=""
        />
      </div>,
    );

    const scrollParent = container.firstElementChild;
    expect(scrollParent).not.toBeNull();

    const sentinel = screen.getByTestId('session-history-load-more-sentinel');
    mockElementRect(scrollParent!, { bottom: 800, top: 0, height: 800 });
    mockElementRect(sentinel, { bottom: 1200, top: 1199, height: 1 });

    flushAnimationFrames();
    expect(onLoadMore).not.toHaveBeenCalled();

    mockElementRect(sentinel, { bottom: 900, top: 899, height: 1 });
    fireEvent.scroll(scrollParent!);
    flushAnimationFrames();

    expect(onLoadMore).toHaveBeenCalledTimes(1);
  });
});