import { render, fireEvent, within } from '@testing-library/react';
import { describe, it, expect, vi, beforeEach } from 'vitest';
import '@testing-library/jest-dom/vitest';
import { AgentToolCallDetails } from '../AgentToolCallDetails';
import type { ToolCall, Message } from '@/models/chat';
import * as toolCallUtils from '@/lib/tool-call-utils';

// #3402: stable clipboard spy so render tests can assert copy payloads.
const { mockCopyToClipboard } = vi.hoisted(() => ({
    mockCopyToClipboard: vi.fn(),
}));

// #3402: stub the markdown renderer so tests can tell the folded error
// summary apart from the full renderer path.
vi.mock('../AgentMessageRenderer', () => ({
    AgentMessageRenderer: ({
        message,
    }: {
        message?: { content?: Array<{ type: string; text?: string }> };
    }) => (
        <div data-testid="message-renderer">
            {(message?.content ?? [])
                .map((c) => (c.type === 'text' ? c.text ?? '' : ''))
                .join('')}
        </div>
    ),
}));

// Mock dependencies that AgentToolCallDetails pulls in via AgentMessageRenderer
vi.mock('@/hooks/use-rust-backend', () => ({
    useRustBackend: () => ({ openExternalUrl: vi.fn() }),
}));

vi.mock('@/hooks/use-settings', () => ({
    useSettings: () => ({
        value: { toolCallGroupVisibleCount: 4, display: { toolDetailLevel: 'developer' } },
        update: vi.fn(),
        isLoading: false,
        error: null,
    }),
}));

vi.mock('@/context/AgentChatContext', () => ({
    useAgentChatActions: () => ({ submit: vi.fn(), injectMessages: vi.fn() }),
}));

vi.mock('@/context/AgentSessionContext', () => ({
    useAgentSessionState: () => ({
        session: { id: 'test-session', assistant: { id: 'test-assistant' } },
    }),
}));

vi.mock('next-themes', () => ({
    useTheme: () => ({ resolvedTheme: 'light' }),
}));

vi.mock('@/hooks/useClipboard', () => ({
    useClipboard: () => ({ copied: false, copyToClipboard: mockCopyToClipboard }),
}));

vi.mock('@/lib/logger', () => ({
    getLogger: () => ({
        info: vi.fn(),
        warn: vi.fn(),
        error: vi.fn(),
        debug: vi.fn(),
    }),
}));

vi.mock('@/lib/backend', () => ({
    openPathWithDefaultApp: vi.fn(),
}));

// Minimal fixtures
const makeToolCall = (args = '{}', name = 'test__myTool'): ToolCall => ({
    id: 'call-1',
    type: 'function',
    function: { name, arguments: args },
});

const makeToolResult = (
    text: string,
    metadata?: Message['metadata'],
): Message =>
    ({
        id: 'msg-result-1',
        sessionId: 'session-1',
        threadId: 'session-1',
        role: 'tool',
        content: [{ type: 'text', text }],
        tool_call_id: 'call-1',
        metadata,
    }) as Message;

const makeUIResourceResult = (): Message =>
    ({
        id: 'msg-result-ui',
        sessionId: 'session-1',
        threadId: 'session-1',
        role: 'tool',
        content: [
            {
                type: 'resource',
                resource: {
                    uri: 'ui://test',
                    mimeType: 'text/html',
                    text: '<p>widget</p>',
                },
            },
        ],
        tool_call_id: 'call-1',
    }) as Message;

describe('AgentToolCallDetails', () => {
    beforeEach(() => {
        mockCopyToClipboard.mockClear();
    });

    it('renders nothing when showDetails is false', () => {
        const { container } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                showDetails={false}
            />,
        );
        // Component must return null — no DOM output at all
        expect(container.firstChild).toBeNull();
    });

    it('renders parameters section when showDetails is true and args are provided', () => {
        const { getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall('{"path": "src/index.ts"}')}
                showDetails={true}
            />,
        );
        expect(getByText('Parameters')).toBeInTheDocument();
    });

    it('renders result section when showDetails is true and toolResult is provided', () => {
        const { getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult('File contents here')}
                showDetails={true}
            />,
        );
        expect(getByText('Result')).toBeInTheDocument();
    });

    it('renders error section with "Error Details" label when hasError is true', () => {
        const { getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult('Something failed')}
                hasError={true}
                showDetails={true}
            />,
        );
        expect(getByText('Error Details')).toBeInTheDocument();
    });

    it('renders loading indicator when isLoading is true', () => {
        const { getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                isLoading={true}
                showDetails={true}
            />,
        );
        expect(getByText('Executing tool...')).toBeInTheDocument();
    });

    it('uses parsedArgs directly and skips parseToolArguments when parsedArgs is provided', () => {
        const parseSpy = vi.spyOn(toolCallUtils, 'parseToolArguments');
        const preParseResult = { file: 'src/main.ts', line: 42 };

        const { getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall('{"should":"not-be-parsed"}')}
                parsedArgs={preParseResult}
                showDetails={true}
            />,
        );

        // parsedArgs data must be displayed (pre-parsed object used, not the raw argument string)
        expect(getByText(/src\/main\.ts/)).toBeInTheDocument();
        // parseToolArguments must NOT have been called — no redundant JSON.parse
        expect(parseSpy).not.toHaveBeenCalled();

        parseSpy.mockRestore();
    });

    it('applies max-h-96 to text tool results', () => {
        const { getByTestId } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult('plain text result')}
                showDetails={true}
            />,
        );
        expect(getByTestId('tool-call-result').className).toContain('max-h-96');
        expect(getByTestId('tool-call-result').className).toContain('overflow-y-auto');
    });

    it('skips max-h-96 when tool result contains a UI resource', () => {
        const { getByTestId } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeUIResourceResult()}
                showDetails={true}
            />,
        );
        expect(getByTestId('tool-call-result').className).not.toContain('max-h-96');
        expect(getByTestId('tool-call-result').className).not.toContain('overflow-y-auto');
    });

    it('prefers structured writeFile UI over markdown summary', () => {
        const { getByTestId, queryByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall('{}', 'workspace__writeFile')}
                toolResult={makeToolResult('✓ Created file markdown summary', {
                    structuredContent: {
                        path: '/workspace/created.ts',
                        action: 'created',
                        bytes_written: 10,
                        lines: 1,
                    },
                })}
                showDetails={true}
            />,
        );
        expect(getByTestId('tool-structured-write-file')).toBeInTheDocument();
        expect(
            queryByText('✓ Created file markdown summary'),
        ).not.toBeInTheDocument();
    });

    it('falls back to markdown when structured payload is invalid', () => {
        const { getByText, queryByTestId } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall('{}', 'workspace__writeFile')}
                toolResult={makeToolResult('plain fallback text', {
                    structuredContent: { action: 'created' },
                })}
                showDetails={true}
            />,
        );
        expect(queryByTestId('tool-structured-write-file')).not.toBeInTheDocument();
        expect(getByText('plain fallback text')).toBeInTheDocument();
    });

    it('styles the error box neutrally without destructive colors (#3401)', () => {
        const { container, getByText } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult('Something failed')}
                hasError={true}
                showDetails={true}
            />,
        );

        const errorBox = getByText('Error Details').parentElement?.querySelector(
            'div[class*="bg-muted/50"]',
        );
        expect(errorBox).not.toBeNull();
        expect(errorBox?.className).not.toContain('destructive');
        expect(
            errorBox?.querySelector('svg')?.getAttribute('class'),
        ).not.toContain('destructive');
        expect(container.querySelector('[class*="destructive"]')).toBeNull();
    });

    // #3402: failed tool-call text = first paragraph + blank line + guidance.
    const ERROR_TEXT =
        '✗ Failed to read file\n\n💡 Suggested Recovery:\n1. Check the path';
    const ERROR_REST = '💡 Suggested Recovery:\n1. Check the path';

    it('shows the error summary and folds the rest under a closed Details element (#3402)', () => {
        const { getByText, getByTestId, queryByTestId } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult(ERROR_TEXT)}
                hasError={true}
                showDetails={true}
            />,
        );

        expect(getByText('✗ Failed to read file')).toBeInTheDocument();

        const details = getByTestId('tool-error-details') as HTMLDetailsElement;
        expect(details.open).toBe(false);
        const toggle = details.querySelector('summary');
        expect(toggle).not.toBeNull();
        expect(
            within(details).getByText(/Suggested Recovery/),
        ).toBeInTheDocument();

        fireEvent.click(toggle as Element);
        expect(details.open).toBe(true);

        expect(queryByTestId('message-renderer')).toBeNull();
    });

    it('copies the folded rest, not the summary (#3402)', () => {
        const { getByRole } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeToolResult(ERROR_TEXT)}
                hasError={true}
                showDetails={true}
            />,
        );

        fireEvent.click(getByRole('button', { name: 'Copy details' }));

        expect(mockCopyToClipboard).toHaveBeenCalledWith(ERROR_REST);
        expect(mockCopyToClipboard).not.toHaveBeenCalledWith(
            '✗ Failed to read file',
        );
    });

    it('keeps AgentMessageRenderer for error results containing a UI resource (#3402)', () => {
        const { getByTestId, queryByTestId } = render(
            <AgentToolCallDetails
                toolCall={makeToolCall()}
                toolResult={makeUIResourceResult()}
                hasError={true}
                showDetails={true}
            />,
        );

        expect(getByTestId('message-renderer')).toBeInTheDocument();
        expect(queryByTestId('tool-error-details')).toBeNull();
    });
});
