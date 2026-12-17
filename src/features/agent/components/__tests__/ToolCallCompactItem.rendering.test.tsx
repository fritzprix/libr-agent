import { render, cleanup, fireEvent } from '@testing-library/react';
import { describe, it, expect, vi, afterEach } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { ToolCallCompactItem } from '../ToolCallCompactItem';
import type { ToolCall, Message } from '@/models/chat';

// Mock dependencies
const mockT = vi.fn((key: string) => key);
vi.mock('react-i18next', () => ({
  useTranslation: () => ({ t: mockT }),
}));

let mockDetailLevel = 'developer';
vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { display: { toolDetailLevel: mockDetailLevel } },
  }),
}));

// Mock AgentToolCallDetails to avoid deep rendering issues and dependencies
vi.mock('../AgentToolCallDetails', () => ({
  AgentToolCallDetails: () => <div data-testid="tool-details" />,
}));

const makeToolCall = (
  id: string,
  name = 'test_tool',
): ToolCall => ({
  id,
  type: 'function',
  function: { name, arguments: '{}' },
});

const makeToolResult = (
  id: string,
  hasError = false,
  overrides: Partial<Message> = {},
): Message => ({
  id: `res-${id}`,
  sessionId: 'test-session',
  threadId: 'test-session',
  role: 'tool',
  content: [{ type: 'text', text: 'result' }],
  tool_call_id: id,
  error: hasError
    ? {
        displayMessage: 'Something went wrong',
        type: 'TOOL_EXECUTION_ERROR',
        recoverable: false,
      }
    : undefined,
  ...overrides,
});

describe('ToolCallCompactItem Rendering and Transitions', () => {
  afterEach(() => {
    cleanup();
    vi.clearAllMocks();
  });

  it('auto-expands in developer mode when an error occurs', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-1');

    // First render: no result
    const { rerender, queryByTestId } = render(
      <ToolCallCompactItem toolCall={toolCall} />,
    );
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();

    // Second render: result with error
    const toolResultWithError = makeToolResult('call-1', true);
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );

    // Should be expanded now
    expect(queryByTestId('tool-details')).toBeInTheDocument();
  });

  it('does not auto-expand in simple mode when an error occurs, but allows manual expansion', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-2');

    const { rerender, queryByTestId, getByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} />,
    );

    const toolResultWithError = makeToolResult('call-2', true);
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );

    // In simple mode, error should NOT auto-expand
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();

    // User can manually expand via toggle button
    fireEvent.click(getByLabelText('agentChat.toolDetails.toggleAriaLabel'));
    expect(queryByTestId('tool-details')).toBeInTheDocument();
  });

  it('keeps expand state when manually expanded in simple mode and switching to developer', () => {
    // 1. Simple mode, no error
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-3');
    const { rerender, queryByTestId, getByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} />,
    );

    // 2. Simple mode, error occurs → remains collapsed
    const toolResultWithError = makeToolResult('call-3', true);
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();

    // Manually expand
    fireEvent.click(getByLabelText('agentChat.toolDetails.toggleAriaLabel'));
    expect(queryByTestId('tool-details')).toBeInTheDocument();

    // 3. Switch to developer mode — expand state persists
    mockDetailLevel = 'developer';
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );

    expect(queryByTestId('tool-details')).toBeInTheDocument();
  });

  it('does NOT re-trigger expansion on subsequent renders if no new transition occurred', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-4');

    // 1. Initial render
    const { rerender, queryByTestId, getByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} />,
    );

    // 2. Error occurs -> auto-expand
    const toolResultWithError = makeToolResult('call-4', true);
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );
    expect(queryByTestId('tool-details')).toBeInTheDocument();

    // 3. User manually collapses it
    const toggleButton = getByLabelText('agentChat.toolDetails.toggleAriaLabel');
    fireEvent.click(toggleButton);
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();

    // 4. Rerender with same props (simulating parent update)
    rerender(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );

    // Should stay collapsed (no new transition)
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();
  });

  it('shows a subtle fallback label while the tool name is still streaming in', () => {
    mockDetailLevel = 'simple';
    const partialToolCall: ToolCall = {
      id: 'call-5',
      type: 'function',
      function: { name: '', arguments: '' },
    };

    const { getByText } = render(
      <ToolCallCompactItem toolCall={partialToolCall} />,
    );

    expect(getByText('agent.toolDetails.preparingTool')).toBeInTheDocument();
  });

  it('opts the expandable item container out of browser scroll anchoring', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-6');
    const { container } = render(<ToolCallCompactItem toolCall={toolCall} />);

    expect(container.firstElementChild).toHaveStyle({ overflowAnchor: 'none' });
  });

  it('shows structured UI details in simple mode without expand', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-7', 'workspace__writeFile');
    const toolResult = makeToolResult('call-7', false, {
      metadata: {
        structuredContent: {
          path: '/workspace/created.ts',
          action: 'created',
          bytes_written: 10,
          lines: 1,
        },
      },
    });

    const { getByTestId, queryByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    expect(getByTestId('tool-details')).toBeInTheDocument();
    expect(
      queryByLabelText('agentChat.toolDetails.toggleAriaLabel'),
    ).not.toBeInTheDocument();
  });

  it('keeps non-UI structured content collapsed in simple mode', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-8', 'knowledge__searchKnowledge');
    const toolResult = makeToolResult('call-8', false, {
      metadata: {
        structuredContent: { mode: 'semantic', results: [] },
      },
    });

    const { queryByTestId } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    expect(queryByTestId('tool-details')).not.toBeInTheDocument();
  });

  it('keeps invalid structured payloads collapsed in simple mode', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-9', 'workspace__writeFile');
    const toolResult = makeToolResult('call-9', false, {
      metadata: {
        structuredContent: { action: 'created' },
      },
    });

    const { queryByTestId } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    expect(queryByTestId('tool-details')).not.toBeInTheDocument();
  });

  it('shows structured UI details in developer mode without a collapse control', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-10', 'workspace__strReplace');
    const toolResult = makeToolResult('call-10', false, {
      metadata: {
        structuredContent: {
          path: 'src/a.ts',
          replacements: 1,
          unified_diff: '-old\n+new\n',
        },
      },
    });

    const { getByTestId, queryByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    expect(getByTestId('tool-details')).toBeInTheDocument();
    expect(
      queryByLabelText('agentChat.toolDetails.toggleAriaLabel'),
    ).not.toBeInTheDocument();
  });

  it('keeps plain text developer results collapsed by default', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-11', 'workspace__readFile');
    const toolResult = makeToolResult('call-11');

    const { queryByTestId, getByLabelText } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    expect(queryByTestId('tool-details')).not.toBeInTheDocument();
    expect(
      getByLabelText('agentChat.toolDetails.toggleAriaLabel'),
    ).toBeInTheDocument();
  });

  it('tints failed rows and the status icon destructively (#3566, supersedes #3401)', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-12');
    const toolResultWithError = makeToolResult('call-12', true);

    const { container } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResultWithError} />,
    );

    // The failure icon and the collapsed-row summary carry the tint.
    expect(container.innerHTML).toContain('text-destructive');
    expect(
      container.querySelector('[data-testid="tool-error-summary"]'),
    ).not.toBeNull();
    // The row chrome stays neutral so the tint reads as the signal.
    expect(container.querySelector('[class*="bg-muted/50"]')).not.toBeNull();
  });

  it('styles cancelled tool calls the same as other failures (#3401)', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-13');
    const cancelledResult = makeToolResult('call-13', false, {
      metadata: {
        toolError: true,
        structuredContent: {
          isError: true,
          cancellation: { cancelledBy: 'user' },
        },
      },
    });

    const { container } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={cancelledResult} />,
    );

    // Cancellation is a failure outcome: same destructive tint (#3566).
    expect(container.innerHTML).toContain('text-destructive');
    expect(container.querySelector('[class*="bg-muted/50"]')).not.toBeNull();
  });

  it('exposes data-testid="tool-call-error" on the collapsed failed item (#3428)', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-14', 'workspace__readFile');
    // The backend marks a failed tool result with metadata.toolError (SSOT).
    const toolResultWithError = makeToolResult('call-14', false, {
      metadata: { toolError: true },
    });

    const { getByTestId, queryByTestId } = render(
      <ToolCallCompactItem
        toolCall={toolCall}
        toolResult={toolResultWithError}
      />,
    );

    // The UI snapshot screen waits on this hook; the item stays collapsed.
    expect(getByTestId('tool-call-error')).toBeInTheDocument();
    expect(queryByTestId('tool-details')).not.toBeInTheDocument();
  });

  it('tints the failed icon destructive and shows a one-line summary in simple mode (#3566)', () => {
    mockDetailLevel = 'simple';
    const toolCall = makeToolCall('call-15');
    const toolResultWithError = makeToolResult('call-15', false, {
      metadata: { toolError: true },
      content: [{ type: 'text', text: 'disk full\n\nstack trace here' }],
    });

    const { getByTestId, getByRole, getByLabelText } = render(
      <ToolCallCompactItem
        toolCall={toolCall}
        toolResult={toolResultWithError}
      />,
    );

    // Terminal failure icon: destructive tint + accessible name.
    const icon = getByRole('img', { name: 'agent.toolFailed' });
    expect(icon).toHaveClass('text-destructive');

    // Collapsed failed row carries a one-line truncated error summary.
    const summary = getByTestId('tool-error-summary');
    expect(summary.textContent).toBe('disk full');
    expect(summary.className).toContain('truncate');
    expect(summary.className).toContain('text-destructive');

    // Expanding swaps the summary for the full details.
    fireEvent.click(getByLabelText('agentChat.toolDetails.toggleAriaLabel'));
    expect(getByTestId('tool-details')).toBeInTheDocument();
    expect(summary).not.toBeInTheDocument();
  });

  it('labels the terminal success icon (#3566)', () => {
    mockDetailLevel = 'developer';
    const toolCall = makeToolCall('call-16');
    const toolResult = makeToolResult('call-16', false);

    const { getByRole } = render(
      <ToolCallCompactItem toolCall={toolCall} toolResult={toolResult} />,
    );

    const icon = getByRole('img', { name: 'agent.toolSucceeded' });
    expect(icon).toHaveClass('text-success');
  });
});
