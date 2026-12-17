import '@testing-library/jest-dom';
import { createRef } from 'react';
import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import {
  AgentChatMessagesFooter,
  AgentChatMessagesHeader,
  AgentChatMessagesList,
} from '../VirtuosoListComponents';
import {
  CHAT_LIST_HEADER_MIN_HEIGHT_PX,
  type AgentChatVirtuosoContext,
} from '../../types';
import type { MessageError } from '@/models/chat';

// ErrorBubble (rendered by the footer) reaches for a router, i18n and the
// logger; none of them matter for the guard under test.
vi.mock('react-router-dom', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    i18n: { language: 'en' },
    t: (_key: string, fallback?: string) => fallback ?? '',
  }),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

function createContext(
  overrides: Partial<AgentChatVirtuosoContext> = {},
): AgentChatVirtuosoContext {
  return {
    agentError: null,
    agentLlmError: null,
    retryAfterModelChange: false,
    requestOpenModelPicker: vi.fn(),
    footerEndRef: createRef<HTMLDivElement | null>(),
    hasOlderMessages: false,
    isLoadingOlderMessages: false,
    latestMessage: undefined,
    loadingOlderLabel: 'Loading older messages...',
    onLoadOlderMessages: vi.fn(),
    pendingApprovals: [],
    respondToToolApproval: vi.fn(),
    retryMessage: vi.fn(),
    scrollToLoadOlderLabel: 'Load older messages',
    sessionAssistantName: 'Agent',
    workflowStatus: 'idle',
    executionMode: 'normal',
    messageLayout: 'bubble',
    ...overrides,
  };
}

describe('VirtuosoListComponents', () => {
  it('keeps a fixed header height when there are no older messages', () => {
    render(<AgentChatMessagesHeader context={createContext()} />);

    const header = screen.getByTestId('agent-chat-messages-header');
    expect(header).toHaveAttribute('aria-hidden', 'true');
    expect(header).toHaveStyle({
      height: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
      minHeight: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
    });
    expect(
      screen.queryByRole('button', { name: 'Load older messages' }),
    ).not.toBeInTheDocument();
  });

  it('reuses the same fixed header height when showing the load-older button', () => {
    render(
      <AgentChatMessagesHeader
        context={createContext({ hasOlderMessages: true })}
      />,
    );

    const header = screen.getByTestId('agent-chat-messages-header');
    expect(header).toHaveAttribute('aria-hidden', 'false');
    expect(header).toHaveStyle({
      height: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
      minHeight: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
    });
    expect(
      screen.getByRole('button', { name: 'Load older messages' }),
    ).toBeInTheDocument();
  });

  it('invokes onLoadOlderMessages when the load-older button is clicked', () => {
    const onLoadOlderMessages = vi.fn();
    render(
      <AgentChatMessagesHeader
        context={createContext({
          hasOlderMessages: true,
          onLoadOlderMessages,
        })}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', { name: 'Load older messages' }),
    );
    expect(onLoadOlderMessages).toHaveBeenCalledTimes(1);
  });

  it('keeps the same button node disabled while the older-page load is in flight', () => {
    render(
      <AgentChatMessagesHeader
        context={createContext({
          hasOlderMessages: true,
          isLoadingOlderMessages: true,
        })}
      />,
    );

    const header = screen.getByTestId('agent-chat-messages-header');
    expect(header).toHaveStyle({
      height: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
      minHeight: `${CHAT_LIST_HEADER_MIN_HEIGHT_PX}px`,
    });
    const button = screen.getByRole('button', {
      name: 'Loading older messages...',
    });
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute('aria-busy', 'true');
    expect(button).toHaveAttribute(
      'data-testid',
      'agent-chat-load-older-button',
    );
  });

  it('does not invoke onLoadOlderMessages while the button is disabled', () => {
    const onLoadOlderMessages = vi.fn();
    render(
      <AgentChatMessagesHeader
        context={createContext({
          hasOlderMessages: true,
          isLoadingOlderMessages: true,
          onLoadOlderMessages,
        })}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', { name: 'Loading older messages...' }),
    );
    expect(onLoadOlderMessages).not.toHaveBeenCalled();
  });

  it('preserves Virtuoso List paddingTop while adding horizontal padding', () => {
    const { container } = render(
      <AgentChatMessagesList
        context={createContext()}
        style={{ paddingTop: '123px', paddingBottom: '45px' }}
        data-testid="agent-chat-messages-list"
      >
        <div>item</div>
      </AgentChatMessagesList>,
    );

    const list = container.querySelector(
      '[data-testid="agent-chat-messages-list"]',
    ) as HTMLDivElement | null;

    expect(list).not.toBeNull();
    expect(list).toHaveStyle({
      paddingTop: '123px',
      paddingBottom: '45px',
      paddingLeft: '16px',
      paddingRight: '16px',
    });
  });

  it('uses wider horizontal padding in document message layout', () => {
    const { container } = render(
      <AgentChatMessagesList
        context={createContext({ messageLayout: 'document' })}
        style={{ paddingTop: '10px' }}
        data-testid="agent-chat-messages-list-document"
      >
        <div>item</div>
      </AgentChatMessagesList>,
    );

    const list = container.querySelector(
      '[data-testid="agent-chat-messages-list-document"]',
    ) as HTMLDivElement | null;

    expect(list).not.toBeNull();
    expect(list).toHaveStyle({
      paddingLeft: '24px',
      paddingRight: '24px',
    });
  });

  describe('live log semantics (#3558)', () => {
    it('exposes the message list as a log', () => {
      const { container } = render(
        <AgentChatMessagesList
          context={createContext()}
          style={{}}
          data-testid="agent-chat-messages-list-log"
        >
          <div>item</div>
        </AgentChatMessagesList>,
      );

      const list = container.querySelector(
        '[data-testid="agent-chat-messages-list-log"]',
      );
      expect(list).toHaveAttribute('role', 'log');
      // The list is virtualized, so it must not live-announce on its own;
      // `agent-chat-live-announcer` owns the announcements.
      expect(list).toHaveAttribute('aria-live', 'off');
    });

    it('marks the list busy while the agent is working and idle when it stops', () => {
      const { container, rerender } = render(
        <AgentChatMessagesList
          context={createContext({ workflowStatus: 'busy' })}
          style={{}}
          data-testid="agent-chat-messages-list-busy"
        >
          <div>item</div>
        </AgentChatMessagesList>,
      );

      const list = () =>
        container.querySelector(
          '[data-testid="agent-chat-messages-list-busy"]',
        );

      expect(list()).toHaveAttribute('aria-busy', 'true');

      rerender(
        <AgentChatMessagesList
          context={createContext({ workflowStatus: 'queued' })}
          style={{}}
          data-testid="agent-chat-messages-list-busy"
        >
          <div>item</div>
        </AgentChatMessagesList>,
      );
      expect(list()).toHaveAttribute('aria-busy', 'true');

      rerender(
        <AgentChatMessagesList
          context={createContext({ workflowStatus: 'idle' })}
          style={{}}
          data-testid="agent-chat-messages-list-busy"
        >
          <div>item</div>
        </AgentChatMessagesList>,
      );
      expect(list()).not.toHaveAttribute('aria-busy');
    });
  });

  describe('session error bubbles', () => {
    const staleError: MessageError = {
      displayMessage: 'The key expired.',
      type: 'AUTHENTICATION_ERROR',
      recoverable: false,
      errorClass: 'userFixable',
    };

    it('shows the error bubble when the session is not running', () => {
      render(
        <AgentChatMessagesFooter
          context={createContext({
            workflowStatus: 'error',
            agentError: staleError,
          })}
        />,
      );

      expect(screen.getByText('The key expired.')).toBeInTheDocument();
    });

    it('hides a stale error bubble while the session is busy', () => {
      render(
        <AgentChatMessagesFooter
          context={createContext({
            workflowStatus: 'busy',
            agentError: staleError,
            agentLlmError: staleError,
          })}
        />,
      );

      expect(screen.queryByText('The key expired.')).not.toBeInTheDocument();
    });

    it('hides a stale error bubble while the session is queued', () => {
      render(
        <AgentChatMessagesFooter
          context={createContext({
            workflowStatus: 'queued',
            agentError: staleError,
          })}
        />,
      );

      expect(screen.queryByText('The key expired.')).not.toBeInTheDocument();
    });
  });
});
