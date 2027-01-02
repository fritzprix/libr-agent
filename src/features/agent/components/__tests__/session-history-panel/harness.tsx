/**
 * Shared harness for the SessionHistoryPanel test modules (#3436).
 *
 * Import this module FIRST in every test file: its `vi.mock` calls register
 * the SessionCard / i18n / scheduled-task / child-count mocks (and install
 * the DOM shims) before `SessionHistoryPanel`'s module graph is evaluated.
 * Each test file gets its own module instance, so the harness state is
 * isolated per file; call `resetSessionHistoryHarness()` in `beforeEach`.
 */
import { screen } from '@testing-library/react';
import { memo } from 'react';
import { vi } from 'vitest';
import type { AgentSession } from '@/models/agent';
import type { ScheduledTask } from '@/lib/backend/scheduled-tasks';

const { sessionCardRenderSpy, scheduledTasksState } = vi.hoisted(() => ({
  sessionCardRenderSpy: vi.fn(),
  scheduledTasksState: { tasks: [] as ScheduledTask[] },
}));

export { sessionCardRenderSpy, scheduledTasksState };

vi.mock('@/features/scheduled-tasks/hooks/useScheduledTasks', () => ({
  useScheduledTasks: () => ({ tasks: scheduledTasksState.tasks }),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (
      key: string,
      defaultString: string,
      options?: Record<string, unknown>,
    ) => {
      if (key === 'sessionHistory.card.fallbackName') {
        return `Session ${String(options?.id ?? '')}`;
      }
      if (key === 'sessionHistory.lineageHint.child') {
        return `Child of ${String(options?.parentName ?? '')}`;
      }
      if (defaultString && options) {
        return Object.entries(options).reduce((text, [optionKey, value]) => {
          return text.replace(`{{${optionKey}}}`, String(value));
        }, defaultString);
      }
      return defaultString || key;
    },
  }),
}));

vi.mock('../../use-known-direct-child-counts', () => ({
  useKnownDirectChildCounts: () => new Map(),
}));

vi.mock('../../SessionCard', () => {
  const MockSessionCard = memo(
    ({
      session,
      descendantCount,
      hasExpandableChildren,
      isExpanded,
      hiddenChildrenCount,
      unloadedChildrenCount,
      onToggleExpand,
      scheduledTask,
    }: {
      session: AgentSession;
      descendantCount: number;
      hasExpandableChildren?: boolean;
      isExpanded?: boolean;
      hiddenChildrenCount?: number;
      unloadedChildrenCount?: number;
      onToggleExpand?: (sessionId: string) => void;
      scheduledTask?: ScheduledTask;
    }) => {
      sessionCardRenderSpy(session.id);
      return (
        <div data-testid={`session-card-${session.id}`}>
          <span>{session.name}</span>
          {scheduledTask ? (
            <span
              data-testid={`scheduled-marker-${session.id}`}
              data-scheduled-task={scheduledTask.id}
            />
          ) : null}
          <span data-testid={`descendants-${session.id}`}>
            {descendantCount}
          </span>
          {hiddenChildrenCount ? (
            <span data-testid={`hidden-children-${session.id}`}>
              {hiddenChildrenCount}
            </span>
          ) : null}
          {unloadedChildrenCount ? (
            <span data-testid={`unloaded-children-${session.id}`}>
              {unloadedChildrenCount}
            </span>
          ) : null}
          {hasExpandableChildren && (
            <button type="button" onClick={() => onToggleExpand?.(session.id)}>
              {isExpanded ? 'Collapse' : 'Expand'}
            </button>
          )}
        </div>
      );
    },
  );
  MockSessionCard.displayName = 'MockSessionCard';
  return { SessionCard: MockSessionCard };
});

global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

if (!HTMLElement.prototype.hasPointerCapture) {
  HTMLElement.prototype.hasPointerCapture = () => false;
}

if (!HTMLElement.prototype.setPointerCapture) {
  HTMLElement.prototype.setPointerCapture = () => {};
}

if (!HTMLElement.prototype.releasePointerCapture) {
  HTMLElement.prototype.releasePointerCapture = () => {};
}

let animationFrameQueue: FrameRequestCallback[] = [];

global.requestAnimationFrame = ((callback: FrameRequestCallback) => {
  animationFrameQueue.push(callback);
  return animationFrameQueue.length;
}) as typeof global.requestAnimationFrame;

global.cancelAnimationFrame = ((id: number) => {
  const index = id - 1;
  if (index >= 0 && index < animationFrameQueue.length) {
    animationFrameQueue[index] = () => {};
  }
}) as typeof global.cancelAnimationFrame;

export function createSession(
  id: string,
  name: string,
  overrides: Partial<AgentSession> = {},
): AgentSession {
  return {
    id,
    name,
    status: 'idle',
    model: 'test-model',
    provider: 'test-provider',
    createdAt: new Date('2026-03-19T00:00:00Z'),
    updatedAt: new Date('2026-03-19T00:00:00Z'),
    executionMode: 'normal',
    ...overrides,
  };
}

export const defaultProps = {
  hasMoreSessions: false,
  isLoadingMoreSessions: false,
  onActiveStatusFilterChange: () => {},
  onSearchQueryChange: () => {},
  onRefresh: () => {},
  onLoadMore: () => {},
  onResume: () => {},
  onDelete: () => {},
  onDeleteOnly: () => {},
  onToggleBookmark: () => {},
};

export function flushAnimationFrames() {
  const callbacks = [...animationFrameQueue];
  animationFrameQueue = [];
  callbacks.forEach((callback) => callback(performance.now()));
}

export function mockElementRect(
  element: Element,
  rect: Partial<DOMRect> & Pick<DOMRect, 'bottom'>,
) {
  Object.defineProperty(element, 'getBoundingClientRect', {
    configurable: true,
    value: () => ({
      x: 0,
      y: 0,
      top: rect.top ?? 0,
      right: rect.right ?? 0,
      bottom: rect.bottom,
      left: rect.left ?? 0,
      width: rect.width ?? 0,
      height: rect.height ?? 0,
      toJSON: () => ({}),
    }),
  });
}

export function getRenderedSessionIds(): string[] {
  return screen
    .getAllByTestId(/^session-card-/)
    .map(
      (element) =>
        element.getAttribute('data-testid')?.replace('session-card-', '') ?? '',
    );
}

/** Resets the render spy, the scheduled-task state, and the RAF queue. */
export function resetSessionHistoryHarness() {
  sessionCardRenderSpy.mockClear();
  scheduledTasksState.tasks = [];
  animationFrameQueue = [];
}
