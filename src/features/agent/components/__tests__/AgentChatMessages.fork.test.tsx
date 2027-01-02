import '@testing-library/jest-dom';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import React from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { AgentChatMessages } from '../AgentChatMessages';
import type { Message } from '@/models/chat';
import type { GroupedMessage } from '@/hooks/useMessageGrouping';
import {
  installMockResizeObserver,
  resetAgentChatMessagesHarness,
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
  mockNavigate,
  mockForkSession,
  toastErrorMock,
} = vi.hoisted(() => ({
  virtuosoMock: vi.fn(),
  scrollToIndexMock: vi.fn(),
  sessionState: { session: { id: 'session-1', assistant: { name: 'Agent' } } },
  chatState: {
    messages: [] as Message[],
    workflowStatus: 'idle' as 'idle' | 'busy',
  },
  hasVirtuosoHandle: { current: true },
  mockNavigate: vi.fn(),
  mockForkSession: vi.fn(),
  toastErrorMock: vi.fn(),
}));

let groupedMessagesMock: GroupedMessage[] = [];
const resizeObserverCallbacks = { current: [] as ResizeObserverCallback[] };

installMockResizeObserver(resizeObserverCallbacks);

// The fork target message: the fork point of a single-bubble group.
const forkSourceMessage: Message = {
  id: 'user-msg-1',
  sessionId: 'session-1',
  threadId: 'session-1',
  role: 'user',
  content: [{ type: 'text', text: 'hello' }],
};

// ---------------------------------------------------------------------------
// Module mocks
// ---------------------------------------------------------------------------

const harness: AgentChatMessagesTestHarness = {
  virtuosoMock,
  scrollToIndexMock,
  sessionState,
  chatState,
  hasVirtuosoHandle,
};

// #3638: the fork action navigates with react-router's useNavigate.
vi.mock('react-router-dom', () => ({
  useNavigate: () => mockNavigate,
}));

// #3638: the fork action calls the agent_fork_session wrapper.
vi.mock('@/lib/backend/session-crud', () => ({
  forkSession: (...args: unknown[]) => mockForkSession(...args),
}));

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: toastErrorMock,
    info: vi.fn(),
  },
}));

vi.mock('@/lib/backend', () => ({
  downloadTextFile: vi.fn(),
  downloadTextPdf: vi.fn(),
  openPathWithDefaultApp: vi.fn(),
}));

vi.mock('@/hooks/useClipboard', () => ({
  useClipboard: () => ({
    copied: false,
    copyToClipboard: vi.fn(),
  }),
}));

vi.mock('@/hooks/use-is-dark-mode', () => ({
  useIsDarkMode: () => true,
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) => fallback || key,
    i18n: { language: 'en' },
  }),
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
  useAgentChatState: () => ({
    workflowStatus: chatState.workflowStatus,
  }),
  useAgentChatActions: () => ({
    prefillComposer: vi.fn(),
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
    getCompactedRange: () => undefined,
  }),
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { display: { messageLayout: 'bubble', toolDetailLevel: 'simple' } },
  }),
}));

vi.mock('@/features/agent/hooks/useAgentResourceAttachment', () => ({
  useAgentResourceAttachment: () => ({ refetchSessionFiles: vi.fn() }),
}));

vi.mock('@/features/agent/hooks/useFileRefetcher', () => ({
  useFileRefetcher: vi.fn(),
}));

// #3638 G1.1: the real useMessageGrouping is used (no mock) so the tool-group
// fork point test exercises the production grouping output.

// The real AgentMessageBubble + MessageActionBar render the fork button;
// only their content renderer is stubbed.
vi.mock('../AgentMessageRenderer', () => ({
  AgentMessageRenderer: ({ content }: { content: unknown }) => (
    <div data-testid="agent-message-renderer">{JSON.stringify(content)}</div>
  ),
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
  Tooltip: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  TooltipTrigger: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  TooltipContent: ({ children }: { children: React.ReactNode }) => (
    <div role="tooltip">{children}</div>
  ),
  TooltipProvider: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
}));

vi.mock('react-virtuoso', () => ({
  Virtuoso: React.forwardRef(function MockVirtuoso(
    props: Record<string, unknown>,
    ref: React.Ref<unknown>,
  ) {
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
// Per-test reset
// ---------------------------------------------------------------------------

beforeEach(() => {
  vi.clearAllMocks();
  resetAgentChatMessagesHarness({
    harness,
    groupedMessagesMock,
    resizeObserverCallbacks,
  });
  // One plain user bubble: the fork point is that message itself.
  groupedMessagesMock.splice(0, groupedMessagesMock.length, {
    type: 'single',
    message: forkSourceMessage,
  });
  chatState.messages = [forkSourceMessage];
  sessionState.session = { id: 'session-1', assistant: { name: 'Agent' } };
  mockForkSession.mockResolvedValue('session-forked-1');
});

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

describe('AgentChatMessages – fork from the message action bar (#3638)', () => {
  it('forks at the clicked message and opens the new session', async () => {
    render(<AgentChatMessages />);

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    );

    await waitFor(() => {
      expect(mockForkSession).toHaveBeenCalledWith('session-1', 'user-msg-1');
      expect(mockNavigate).toHaveBeenCalledWith('/agent/session-forked-1');
    });
  });

  // #3638 G1.1: a real tool_group keeps only the assistant message in
  // `messages`; the consumed tool result ids are recorded in
  // `coveredMessageIds`. Forking the group must use the last tool result id,
  // not the assistant message id, so the fork keeps the tool chain.
  it('forks at the last tool result for a real tool_group', async () => {
    const assistantMsg: Message = {
      id: 'assistant-msg-1',
      sessionId: 'session-1',
      threadId: 'session-1',
      role: 'assistant',
      content: [{ type: 'text', text: 'calling a tool' }],
      tool_calls: [
        {
          id: 'call-1',
          type: 'function',
          function: { name: 'workspace__runShell', arguments: '{}' },
        },
      ],
    };
    const toolResult: Message = {
      id: 'tool-result-1',
      sessionId: 'session-1',
      threadId: 'session-1',
      role: 'tool',
      tool_call_id: 'call-1',
      content: [{ type: 'text', text: 'Tool result' }],
    };
    chatState.messages = [forkSourceMessage, assistantMsg, toolResult];

    render(<AgentChatMessages />);

    // Scope to the tool-group bubble: the user bubble above also has a Fork
    // button (forking at the user message itself).
    const toolGroupFooter = screen.getByTestId('message-footer');
    fireEvent.click(
      within(toolGroupFooter).getByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    );

    await waitFor(() => {
      expect(mockForkSession).toHaveBeenCalledWith(
        'session-1',
        'tool-result-1',
      );
      expect(mockNavigate).toHaveBeenCalledWith('/agent/session-forked-1');
    });
  });

  it('toasts the error and stays on the current session when the fork fails', async () => {
    mockForkSession.mockRejectedValueOnce(new Error('fork failed'));

    render(<AgentChatMessages />);

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    );

    await waitFor(() => {
      expect(toastErrorMock).toHaveBeenCalledWith(
        'agent.bubble.actionBar.forkError',
      );
    });
    expect(mockNavigate).not.toHaveBeenCalled();
  });
});