import '@testing-library/jest-dom';
import { fireEvent, render, screen } from '@testing-library/react';
import React from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentChatMessages } from '../AgentChatMessages';
import type { Message } from '@/models/chat';
import type { GroupedMessage } from '@/hooks/useMessageGrouping';
import {
  installMockResizeObserver,
  resetAgentChatMessagesHarness,
  virtuosoIndexOffset,
  type AgentChatMessagesTestHarness,
} from './AgentChatMessages.compaction-setup';

// ---------------------------------------------------------------------------
// Vitest hoisted shared state
// ---------------------------------------------------------------------------

const {
  virtuosoMock,
  scrollToIndexMock,
  sessionState,
  chatState,
  hasVirtuosoHandle,
  compactedRange,
} =
  vi.hoisted(() => ({
    virtuosoMock: vi.fn(),
    scrollToIndexMock: vi.fn(),
    sessionState: { session: { id: 'session-1', assistant: { name: 'Agent' } } },
    chatState: { messages: [] as Message[], workflowStatus: 'idle' as 'idle' | 'busy' },
    hasVirtuosoHandle: { current: true },
    compactedRange: {
      toId: 'tool-1',
      summary: 'Compacted summary',
      latestIncludedPreview: 'Backend latest preview',
      condensedCount: 3,
    },
  }));

let groupedMessagesMock: GroupedMessage[] = [];
const resizeObserverCallbacks = { current: [] as ResizeObserverCallback[] };

installMockResizeObserver(resizeObserverCallbacks);

// ---------------------------------------------------------------------------
// Module mocks (same scaffolding as the rendering test)
// ---------------------------------------------------------------------------

const harness: AgentChatMessagesTestHarness = {
  virtuosoMock,
  scrollToIndexMock,
  sessionState,
  chatState,
  hasVirtuosoHandle,
};

// #3638: AgentChatMessages uses useNavigate for the fork action; the
// bare renders in these suites have no <Router>, so stub the hook.
const mockNavigate = vi.fn();
vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChat: () => ({
    messages: chatState.messages,
    pendingMessages: [],
    pendingQueue: [],
    error: undefined,
    llmError: undefined,
    retryMessage: vi.fn(),
    workflowStatus: chatState.workflowStatus,
  }),
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSession: () => ({
    session: sessionState.session,
    pendingApprovals: [],
    respondToToolApproval: vi.fn(),
  }),
}));

vi.mock('@/context/LLMServiceContext', () => ({
  useLLMService: () => ({
    getCompactedRange: () => compactedRange,
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { display: { messageLayout: 'bubble' } },
  }),
}));

vi.mock('@/features/agent/hooks/useAgentResourceAttachment', () => ({
  useAgentResourceAttachment: () => ({ refetchSessionFiles: vi.fn() }),
}));

vi.mock('@/features/agent/hooks/useFileRefetcher', () => ({
  useFileRefetcher: vi.fn(),
}));

vi.mock('@/hooks/useMessageGrouping', () => ({
  useMessageGrouping: () => ({
    groupedMessages: groupedMessagesMock.slice(),
    toolResultsMap: new Map(),
  }),
}));

vi.mock('../AgentMessageBubble', () => ({
  AgentMessageBubble: () => <div>message bubble</div>,
}));

vi.mock('@/features/agent/components/shared', () => ({
  AnalysisLoader: () => <div>analysis loader</div>,
}));

vi.mock('../shared/CompactEventDivider', () => ({
  CompactEventDivider: () => <div>compact divider</div>,
}));

vi.mock('@/features/agent/components/PendingApprovalWidget', () => ({
  PendingApprovalWidget: () => <div>pending approvals</div>,
}));

vi.mock('@/components/shared/ErrorBubble', () => ({
  ErrorBubble: () => <div>error bubble</div>,
}));

vi.mock('@/components/ui/tooltip', () => ({
  Tooltip: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  TooltipTrigger: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  TooltipContent: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
  TooltipProvider: ({ children }: { children: React.ReactNode }) => <div>{children}</div>,
}));

vi.mock('react-virtuoso', () => ({
  Virtuoso: React.forwardRef(function MockVirtuoso(props, ref) {
    React.useImperativeHandle(
      ref,
      () =>
        hasVirtuosoHandle.current
          ? { scrollToIndex: scrollToIndexMock }
          : (null as unknown as { scrollToIndex: typeof scrollToIndexMock }),
      [ref, hasVirtuosoHandle.current],
    );
    return virtuosoMock(props);
  }),
}));

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function makeMessage(id: string, text: string): Message {
  return {
    id,
    sessionId: 'session-1',
    threadId: 'session-1',
    role: 'assistant',
    content: [{ type: 'text', text }],
  };
}

function singleEntry(message: Message): GroupedMessage {
  return {
    type: 'single',
    message,
    messages: [message],
    coveredMessageIds: [message.id],
  } as GroupedMessage;
}

function getStops(): HTMLElement[] {
  return Array.from(
    document.querySelectorAll<HTMLElement>('[data-message-index]'),
  );
}

// ---------------------------------------------------------------------------
// Per-test reset
// ---------------------------------------------------------------------------

beforeEach(() => {
  resetAgentChatMessagesHarness({
    harness,
    groupedMessagesMock,
    resizeObserverCallbacks,
  });
});

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('AgentChatMessages – keyboard message navigation (#3579)', () => {
  it('exposes one roving tab stop per mounted message group', () => {
    const first = makeMessage('m1', 'First message');
    const second = makeMessage('m2', 'Second message');
    chatState.messages = [first, second];
    groupedMessagesMock.splice(0, groupedMessagesMock.length, singleEntry(first), singleEntry(second));

    render(<AgentChatMessages />);

    const stops = getStops();
    expect(stops).toHaveLength(2);
    expect(stops[0]).toHaveAttribute('data-message-index', '0');
    expect(stops[0]).toHaveAttribute('tabindex', '0');
    expect(stops[1]).toHaveAttribute('tabindex', '-1');
  });

  it('moves focus with ArrowDown/ArrowUp and announces the position (#3579)', () => {
    const first = makeMessage('m1', 'First message');
    const second = makeMessage('m2', 'Second message');
    chatState.messages = [first, second];
    groupedMessagesMock.splice(0, groupedMessagesMock.length, singleEntry(first), singleEntry(second));

    render(<AgentChatMessages />);

    const announcer = screen.getByTestId('agent-chat-live-announcer');
    expect(announcer).toHaveTextContent('');

    let stops = getStops();
    fireEvent.keyDown(stops[0], { key: 'ArrowDown' });

    stops = getStops();
    expect(document.activeElement).toBe(stops[1]);
    expect(announcer).toHaveTextContent('Message 2 of 2');

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(stops[0]);
    expect(announcer).toHaveTextContent('Message 1 of 2');
  });

  it('keeps the roving stop and the announcement on the Virtuoso group index when earlier groups are unmounted (#3622 G1.1)', () => {
    const first = makeMessage('m1', 'First message');
    const second = makeMessage('m2', 'Second message');
    chatState.messages = [first, second];
    groupedMessagesMock.splice(0, groupedMessagesMock.length, singleEntry(first), singleEntry(second));
    // Simulate Virtuoso mounting only groups 20..21 of a longer conversation.
    virtuosoIndexOffset.current = 20;

    render(<AgentChatMessages />);

    const stops = getStops();
    expect(stops[0]).toHaveAttribute('data-message-index', '20');
    expect(stops[1]).toHaveAttribute('data-message-index', '21');

    stops[0].focus();
    fireEvent.keyDown(stops[0], { key: 'ArrowDown' });

    const after = getStops();
    expect(document.activeElement).toBe(after[1]);
    // The roving tab stop follows the focused GROUP index (21), not the DOM
    // position (1) — otherwise no mounted stop keeps tabIndex="0".
    expect(after[1]).toHaveAttribute('tabindex', '0');
    expect(after[0]).toHaveAttribute('tabindex', '-1');
    expect(screen.getByTestId('agent-chat-live-announcer')).toHaveTextContent(
      'Message 22 of 2',
    );
  });

  it('does not move focus when the event is not inside the message list', () => {
    const first = makeMessage('m1', 'First message');
    const second = makeMessage('m2', 'Second message');
    chatState.messages = [first, second];
    groupedMessagesMock.splice(0, groupedMessagesMock.length, singleEntry(first), singleEntry(second));

    render(<AgentChatMessages />);

    // An ArrowDown fired on a detached node (outside the list) must be ignored.
    const outside = document.createElement('input');
    document.body.appendChild(outside);
    fireEvent.keyDown(outside, { key: 'ArrowDown' });
    const stops = getStops();
    expect(document.activeElement).not.toBe(stops[1]);
    outside.remove();
  });
});