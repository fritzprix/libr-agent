import { render, screen, fireEvent, cleanup } from '@testing-library/react';
import { describe, it, expect, vi, afterEach } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { AgentMessageBubble } from '../AgentMessageBubble';
import type { Message } from '@/models/chat';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) => fallback || key,
    i18n: { language: 'en' },
  }),
}));

vi.mock('../AgentMessageRenderer', () => ({
  AgentMessageRenderer: ({ content }: { content: unknown }) => (
    <div data-testid="agent-message-renderer">{JSON.stringify(content)}</div>
  ),
}));

vi.mock('../MessageActionBar', () => ({
  MessageActionBar: () => <div data-testid="message-action-bar" />,
}));

const createMessage = (overrides: Partial<Message> = {}): Message => ({
  id: 'msg-1',
  sessionId: 'session-1',
  threadId: 'session-1',
  role: 'tool',
  content: [{ type: 'text', text: 'Error: file not found' }],
  createdAt: new Date(),
  ...overrides,
});

describe('AgentMessageBubble - Collapsible Tool Error Group', () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  describe('Simple mode (toolDetailLevel === "simple")', () => {
    it('is collapsed by default for toolErrorGroup', () => {
      const msg = createMessage();

      render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      const header = screen.getByRole('button');
      expect(header).toBeInTheDocument();
      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.getByText('Tool call did not finish')).toBeInTheDocument();
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();
    });

    it('displays error count when multiple messages are grouped', () => {
      const msg1 = createMessage({ id: 'msg-1' });
      const msg2 = createMessage({ id: 'msg-2' });
      const msg3 = createMessage({ id: 'msg-3' });

      render(
        <AgentMessageBubble
          message={msg1}
          groupedMessages={[msg1, msg2, msg3]}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(screen.getByText('(3)')).toBeInTheDocument();
    });

    it('does not display count when only 1 message is in groupedMessages', () => {
      const msg = createMessage();

      render(
        <AgentMessageBubble
          message={msg}
          groupedMessages={[msg]}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(screen.queryByText(/\(1\)/)).not.toBeInTheDocument();
    });

    it('expands and collapses upon clicking the header', () => {
      const msg = createMessage();

      render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      const header = screen.getByRole('button');
      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();

      // Click to expand
      fireEvent.click(header);
      expect(header).toHaveAttribute('aria-expanded', 'true');
      expect(screen.getByTestId('agent-message-renderer')).toBeInTheDocument();

      // Click to collapse again
      fireEvent.click(header);
      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();
    });

    it('follows live toolDetailLevel prop changes when user has not manually toggled', () => {
      const msg = createMessage();

      const { rerender } = render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      const header = screen.getByRole('button');
      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();

      // Switch to developer mode
      rerender(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="developer"
        />,
      );

      expect(header).toHaveAttribute('aria-expanded', 'true');
      expect(screen.getByTestId('agent-message-renderer')).toBeInTheDocument();

      // Switch back to simple mode
      rerender(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();
    });
  });

  describe('Developer mode (toolDetailLevel === "developer")', () => {
    it('is expanded by default for toolErrorGroup', () => {
      const msg = createMessage();

      render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="developer"
        />,
      );

      const header = screen.getByRole('button');
      expect(header).toHaveAttribute('aria-expanded', 'true');
      expect(screen.getByTestId('agent-message-renderer')).toBeInTheDocument();

      // Can be collapsed by user
      fireEvent.click(header);
      expect(header).toHaveAttribute('aria-expanded', 'false');
      expect(screen.queryByTestId('agent-message-renderer')).not.toBeInTheDocument();
    });
  });

  describe('Normal messages (toolErrorGroup === false)', () => {
    it('renders normal header and content without toolError collapsible header', () => {
      const msg = createMessage({ role: 'assistant', content: [{ type: 'text', text: 'Hello' }] });

      render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={false}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(screen.queryByText('Tool call did not finish')).not.toBeInTheDocument();
      expect(screen.getByTestId('agent-message-renderer')).toBeInTheDocument();
    });
  });

  describe('Neutral styling for tool failures (#3401)', () => {
    it('renders the tool-error group without destructive colors', () => {
      const msg = createMessage();

      const { container } = render(
        <AgentMessageBubble
          message={msg}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(screen.getByText('Tool call did not finish')).toBeInTheDocument();
      expect(container.innerHTML).not.toContain('destructive');
    });

    it('renders cancelled tool calls with the same neutral styling', () => {
      const cancelled = createMessage({
        id: 'msg-cancelled',
        metadata: {
          toolError: true,
          structuredContent: {
            isError: true,
            cancellation: { cancelledBy: 'user' },
          },
        },
      });

      const { container } = render(
        <AgentMessageBubble
          message={cancelled}
          toolErrorGroup={true}
          messageLayout="document"
          toolDetailLevel="simple"
        />,
      );

      expect(container.innerHTML).not.toContain('destructive');
    });
  });
});

describe('AgentMessageBubble - document-mode footer reveal (#3463)', () => {
  const finePointer = '[@media(hover:hover)_and_(pointer:fine)]';

  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it('hides actions and timestamp together on fine-pointer devices', () => {
    const msg = createMessage({
      role: 'assistant',
      content: [{ type: 'text', text: 'Hello' }],
    });

    render(
      <AgentMessageBubble
        message={msg}
        toolErrorGroup={false}
        messageLayout="document"
        toolDetailLevel="simple"
      />,
    );

    const footer = screen.getByTestId('message-footer');
    // The timestamp lives inside the reveal wrapper, never alone.
    expect(footer).toContainElement(screen.getByTestId('message-timestamp'));
    expect(footer).toContainElement(screen.getByTestId('message-action-bar'));
    expect(footer).toHaveClass(
      `${finePointer}:opacity-0`,
      `${finePointer}:group-hover/message:opacity-100`,
      `${finePointer}:focus-within:opacity-100`,
    );
    // Touch / coarse pointers keep the footer visible: no base opacity-0.
    expect(footer).not.toHaveClass('opacity-0');
  });

  it('reveals the streaming timestamp with the same media rule', () => {
    const msg = createMessage({
      role: 'assistant',
      content: [{ type: 'text', text: 'Hello' }],
      isStreaming: true,
    });

    render(
      <AgentMessageBubble
        message={msg}
        toolErrorGroup={false}
        messageLayout="document"
        toolDetailLevel="simple"
      />,
    );

    const timestamp = screen.getByTestId('message-timestamp');
    expect(timestamp.parentElement).toHaveClass(
      `${finePointer}:opacity-0`,
      `${finePointer}:group-hover/message:opacity-100`,
    );
  });

  it('keeps the document footer programmatically focusable for the E2E reveal', () => {
    const msg = createMessage({
      role: 'assistant',
      content: [{ type: 'text', text: 'Hello' }],
    });

    render(
      <AgentMessageBubble
        message={msg}
        toolErrorGroup={false}
        messageLayout="document"
        toolDetailLevel="simple"
      />,
    );

    // The snapshot runner focuses the footer to show the focus-within half
    // of the reveal rule (#3466 G1.1, owner decision); tabIndex={-1} keeps
    // it out of the tab order so only the runner or a click focuses it.
    expect(screen.getByTestId('message-footer')).toHaveAttribute(
      'tabindex',
      '-1',
    );
  });

  it('marks the user footer so snapshot waits target the assistant footer', () => {
    const msg = createMessage({
      role: 'user',
      content: [{ type: 'text', text: 'Hello' }],
    });

    render(
      <AgentMessageBubble
        message={msg}
        toolErrorGroup={false}
        messageLayout="document"
        toolDetailLevel="simple"
      />,
    );

    // The UI snapshot screen waits on `message-footer`; a match on the user
    // turn's hidden footer would capture mid-turn (issue #3463 review).
    expect(screen.getByTestId('message-footer-user')).toBeInTheDocument();
    expect(screen.queryByTestId('message-footer')).not.toBeInTheDocument();
  });

  it('keeps the bubble-layout footer always visible', () => {
    const msg = createMessage({
      role: 'assistant',
      content: [{ type: 'text', text: 'Hello' }],
    });

    render(
      <AgentMessageBubble
        message={msg}
        toolErrorGroup={false}
        messageLayout="bubble"
        toolDetailLevel="simple"
      />,
    );

    const footer = screen.getByTestId('message-footer');
    expect(footer).toContainElement(screen.getByTestId('message-timestamp'));
    expect(footer).not.toHaveClass(`${finePointer}:opacity-0`);
  });
});
