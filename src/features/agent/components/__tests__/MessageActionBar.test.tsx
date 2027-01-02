import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';
import type { Message } from '@/models/chat';
import type { MCPContent } from '@/lib/mcp';
import { MessageActionBar } from '../MessageActionBar';

const mockCopyToClipboard = vi.fn();
const mockPrefillComposer = vi.fn();
// #3753: mutable workflow status so tests can assert the edit gate.
const mockChatState = { workflowStatus: 'idle' as string };

vi.mock('@/context/AgentChatContext', () => ({
  useAgentChatActions: () => ({
    prefillComposer: (...args: unknown[]) => mockPrefillComposer(...args),
  }),
  useAgentChatState: () => ({
    workflowStatus: mockChatState.workflowStatus,
  }),
}));
const mockSerialize = vi.fn();
const mockSerializeForDownload = vi.fn();
const mockDownloadTextFile = vi.fn();
const mockDownloadTextPdf = vi.fn();
const mockPrepareMarkdownForPdfExport = vi.fn();

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => key,
  }),
}));

vi.mock('@/hooks/useClipboard', () => ({
  useClipboard: () => ({
    copied: false,
    copyToClipboard: mockCopyToClipboard,
  }),
}));

vi.mock('@/hooks/use-is-dark-mode', () => ({
  useIsDarkMode: () => true,
}));

vi.mock('@/components/ui/tooltip', () => ({
  Tooltip: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  TooltipTrigger: ({ children }: { children: React.ReactNode }) => <>{children}</>,
  TooltipContent: ({ children }: { children: React.ReactNode }) => (
    <div role="tooltip">{children}</div>
  ),
}));

vi.mock('@/components/ui/dropdown-menu', () => ({
  DropdownMenu: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  DropdownMenuTrigger: ({ children }: { children: React.ReactNode }) => (
    <div>{children}</div>
  ),
  DropdownMenuContent: ({ children }: { children: React.ReactNode }) => (
    <div role="menu">{children}</div>
  ),
  DropdownMenuItem: ({
    children,
    onSelect,
  }: {
    children: React.ReactNode;
    onSelect?: (event: Event) => void;
  }) => (
    <button
      type="button"
      role="menuitem"
      onClick={() =>
        onSelect?.({
          preventDefault() {},
          stopPropagation() {},
        } as Event)
      }
    >
      {children}
    </button>
  ),
}));

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
  },
}));

vi.mock('@/features/agent/lib/message-serialization', async () => {
  const actual = await vi.importActual<
    typeof import('@/features/agent/lib/message-serialization')
  >('@/features/agent/lib/message-serialization');
  return {
    ...actual,
    serializeMessageForClipboard: (...args: unknown[]) => mockSerialize(...args),
    serializeMessageForDownload: (...args: unknown[]) =>
      mockSerializeForDownload(...args),
  };
});

vi.mock('@/features/agent/lib/pdf-export-preprocess', () => ({
  prepareMarkdownForPdfExport: (...args: unknown[]) =>
    mockPrepareMarkdownForPdfExport(...args),
}));

vi.mock('@/lib/backend', () => ({
  downloadTextFile: (...args: unknown[]) => mockDownloadTextFile(...args),
  downloadTextPdf: (...args: unknown[]) => mockDownloadTextPdf(...args),
  openPathWithDefaultApp: vi.fn(),
}));

vi.mock('@/lib/notify-file-download', () => ({
  DOWNLOAD_CANCELLED: 'DOWNLOAD_CANCELLED',
  notifyFileDownloadSuccess: vi.fn(),
}));

function createMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: 'msg-1',
    sessionId: 'session-1',
    threadId: 'session-1',
    role: 'assistant',
    content: [{ type: 'text', text: 'Hello' }],
    ...overrides,
  };
}

describe('MessageActionBar', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mockChatState.workflowStatus = 'idle';
    mockSerialize.mockReturnValue('[{"id":"call-1"}]');
    mockSerializeForDownload.mockReturnValue('## Answer\n\n- point one');
    mockCopyToClipboard.mockResolvedValue(undefined);
    mockDownloadTextFile.mockResolvedValue('/tmp/message.md');
    mockDownloadTextPdf.mockResolvedValue('/tmp/message.pdf');
    mockPrepareMarkdownForPdfExport.mockResolvedValue({
      content: '## Answer\n\n- point one',
      embeddedImages: [],
    });
  });

  // #3578/#3740: edit is gated by `canEdit`, not by `tone`.
  // #3753: the control starts an edit-and-rerun, so the prefill carries the
  // message id.
  it('starts an edit-and-rerun with the message text and id (#3578, #3753)', () => {
    render(
      <MessageActionBar
        message={createMessage({
          role: 'user',
          content: [{ type: 'text', text: 'fix the bug' }],
        })}
        canEdit
      />,
    );

    const edit = screen.getByRole('button', {
      name: 'agent.bubble.actionBar.editAria',
    });
    fireEvent.click(edit);
    expect(mockPrefillComposer).toHaveBeenCalledWith('fix the bug', 'msg-1');
  });

  it('shows edit-and-rerun with assistant tone for the document layout (#3740)', () => {
    render(
      <MessageActionBar
        message={createMessage({
          role: 'user',
          content: [{ type: 'text', text: 'fix the bug' }],
        })}
        tone="assistant"
        canEdit
      />,
    );

    const edit = screen.getByRole('button', {
      name: 'agent.bubble.actionBar.editAria',
    });
    fireEvent.click(edit);
    expect(mockPrefillComposer).toHaveBeenCalledWith('fix the bug', 'msg-1');
  });

  it('disables the edit button while the workflow is not idle (#3753)', () => {
    mockChatState.workflowStatus = 'busy';

    render(
      <MessageActionBar
        message={createMessage({
          role: 'user',
          content: [{ type: 'text', text: 'fix the bug' }],
        })}
        canEdit
      />,
    );

    const edit = screen.getByRole('button', {
      name: 'agent.bubble.actionBar.editAria',
    });
    expect(edit).toBeDisabled();
    fireEvent.click(edit);
    expect(mockPrefillComposer).not.toHaveBeenCalled();
  });

  it('hides edit-and-resend when canEdit is not set (#3578)', () => {
    render(<MessageActionBar message={createMessage()} />);

    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.editAria',
      }),
    ).not.toBeInTheDocument();
  });

  it('hides edit-and-resend for a user-tone message without canEdit (#3578)', () => {
    render(
      <MessageActionBar
        message={createMessage({
          role: 'user',
          content: [{ type: 'text', text: 'fix the bug' }],
        })}
        tone="user"
      />,
    );

    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.editAria',
      }),
    ).not.toBeInTheDocument();
  });

  it('copies plain text for a normal message (not thinking/tools dump)', async () => {
    render(<MessageActionBar message={createMessage()} />);

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    );

    await waitFor(() => {
      expect(mockCopyToClipboard).toHaveBeenCalledWith('Hello');
    });
    expect(mockSerialize).not.toHaveBeenCalled();
  });

  it('shows regenerate only when canRegenerate is set', async () => {
    const onRegenerate = vi.fn().mockResolvedValue(undefined);
    const { rerender } = render(
      <MessageActionBar message={createMessage()} />,
    );

    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.regenerateAria',
      }),
    ).not.toBeInTheDocument();

    rerender(
      <MessageActionBar
        message={createMessage()}
        canRegenerate
        onRegenerate={onRegenerate}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.regenerateAria',
      }),
    );

    await waitFor(() => {
      expect(onRegenerate).toHaveBeenCalledTimes(1);
    });
  });

  it('keeps a single primary copy control (no text-only button)', () => {
    render(<MessageActionBar message={createMessage()} />);

    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    ).toBeVisible();
    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.copyTextAria',
      }),
    ).not.toBeInTheDocument();
    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.copyFullAria',
      }),
    ).not.toBeInTheDocument();
  });

  it('exposes copy, tools, and export actions', () => {
    render(<MessageActionBar message={createMessage()} />);

    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    ).toBeVisible();
    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyToolsAria',
      }),
    ).toBeVisible();
    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.exportAria',
      }),
    ).toBeVisible();
  });

  it('runs PDF preprocess and forwards embeddedImages to downloadTextPdf', async () => {
    const preprocessed = {
      content: '![Mermaid diagram](libragent-pdf-embed:0)\n',
      embeddedImages: [{ dataBase64: 'aaaPNG' }],
    };
    mockPrepareMarkdownForPdfExport.mockResolvedValueOnce(preprocessed);
    mockSerializeForDownload.mockReturnValueOnce(
      '```mermaid\nflowchart TD\nA-->B\n```\n',
    );

    render(<MessageActionBar message={createMessage()} />);

    fireEvent.click(
      screen.getByRole('menuitem', {
        name: 'agent.bubble.actionBar.exportPdf',
      }),
    );

    await waitFor(() => {
      expect(mockPrepareMarkdownForPdfExport).toHaveBeenCalledWith(
        '```mermaid\nflowchart TD\nA-->B\n```\n',
        { isDark: true },
      );
      expect(mockDownloadTextPdf).toHaveBeenCalledWith({
        fileName: 'message.pdf',
        content: preprocessed.content,
        embeddedImages: preprocessed.embeddedImages,
      });
    });
  });

  it('copy prefers reportResult document over wrapper transcript', async () => {
    mockCopyToClipboard.mockResolvedValue(undefined);

    render(
      <MessageActionBar
        message={createMessage({
          role: 'tool',
          content: [{ type: 'text', text: 'Final result reported STOP' }],
          metadata: {
            structuredContent: {
              type: 'reportResult',
              status: 'success',
              title: 'Ship',
              result: 'ok',
              deliverables: [],
            },
          },
        })}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    );

    await waitFor(() => {
      expect(mockCopyToClipboard).toHaveBeenCalled();
    });
    const copied = String(mockCopyToClipboard.mock.calls[0]?.[0] ?? '');
    expect(copied).toBe('ok');
    expect(copied).not.toContain('STOP');
  });

  it('copy uses bubble reportResult document, not first narration', async () => {
    mockCopyToClipboard.mockResolvedValue(undefined);

    const displayContent: MCPContent[] = [
      { type: 'text', text: 'FIRST RESPONSE: planning...' },
      {
        type: 'tool_call',
        id: 'call-report',
        name: 'ui__reportResult',
        arguments: '{}',
      },
    ];
    const toolResultsMap = new Map<string, Message>([
      [
        'call-report',
        createMessage({
          id: 'tool-report',
          role: 'tool',
          tool_call_id: 'call-report',
          content: [{ type: 'text', text: 'Final result reported STOP' }],
          metadata: {
            structuredContent: {
              type: 'reportResult',
              status: 'success',
              title: 'Deliverable',
              criteria: 'Must ship',
              proof: 'CI green',
              result: 'REPORT BODY',
              deliverables: [],
            },
          },
        }),
      ],
    ]);

    render(
      <MessageActionBar
        message={createMessage({
          content: [{ type: 'text', text: 'FIRST RESPONSE: planning...' }],
          tool_calls: [
            {
              id: 'call-search',
              type: 'function',
              function: { name: 'workspace__runShell', arguments: '{}' },
            },
          ],
        })}
        displayContent={displayContent}
        toolResultsMap={toolResultsMap}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    );

    await waitFor(() => {
      expect(mockCopyToClipboard).toHaveBeenCalled();
    });
    const copied = String(mockCopyToClipboard.mock.calls[0]?.[0] ?? '');
    expect(copied).toBe('REPORT BODY');
    expect(copied).not.toContain('FIRST RESPONSE');
    expect(mockSerialize).not.toHaveBeenCalled();
  });

  it('disables copy and export when the bubble has no document or text', () => {
    render(
      <MessageActionBar
        message={createMessage({
          content: [],
          thinking: undefined,
        })}
      />,
    );

    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.copyAria',
      }),
    ).toBeDisabled();
    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.exportAria',
      }),
    ).toBeDisabled();
  });

  it('exports old interactive form HTML as .html and hides PDF', async () => {
    mockDownloadTextFile.mockResolvedValue('/tmp/Widget.html');
    mockSerializeForDownload.mockReturnValue('<p>Hi</p>\n');

    const html = [
      '<div id="content-title">A/B:Widget</div>',
      '<script id="raw-data" type="application/json">"<p>Hi</p>\\n"</script>',
    ].join('');

    render(
      <MessageActionBar
        message={createMessage({
          role: 'tool',
          content: [
            {
              type: 'resource',
              resource: {
                uri: 'ui://interactive/xyz',
                mimeType: 'text/html',
                text: html,
              },
            } as MCPContent,
          ],
        })}
      />,
    );

    expect(
      screen.queryByRole('menuitem', {
        name: 'agent.bubble.actionBar.exportPdf',
      }),
    ).not.toBeInTheDocument();
    expect(
      screen.getByRole('menuitem', {
        name: 'agent.bubble.actionBar.exportHtml',
      }),
    ).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole('menuitem', {
        name: 'agent.bubble.actionBar.exportHtml',
      }),
    );

    await waitFor(() => {
      expect(mockDownloadTextFile).toHaveBeenCalledWith({
        fileName: 'A_B_Widget.html',
        content: '<p>Hi</p>\n',
      });
    });
  });
});

// #3638: the fork button creates a new session from the fork point message.
describe('MessageActionBar – fork button (#3638)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('shows the fork button on user messages and forks at the fork point', async () => {
    const onFork = vi.fn().mockResolvedValue(undefined);
    render(
      <MessageActionBar
        message={createMessage({
          role: 'user',
          content: [{ type: 'text', text: 'fix the bug' }],
        })}
        tone="user"
        forkPointMessageId="user-msg-1"
        onFork={onFork}
      />,
    );

    const fork = screen.getByRole('button', {
      name: 'agent.bubble.actionBar.forkAria',
    });
    expect(fork).toBeVisible();

    fireEvent.click(fork);
    expect(onFork).toHaveBeenCalledWith('user-msg-1');
    // Flush the busy-state reset so React does not warn about a late update.
    await waitFor(() => {
      expect(fork).toBeEnabled();
    });
  });

  it('shows the fork button on assistant messages', () => {
    render(
      <MessageActionBar
        message={createMessage()}
        forkPointMessageId="msg-1"
        onFork={vi.fn().mockResolvedValue(undefined)}
      />,
    );

    expect(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    ).toBeVisible();
  });

  it('hides the fork button when no fork handler is provided', () => {
    render(
      <MessageActionBar message={createMessage()} forkPointMessageId="msg-1" />,
    );

    expect(
      screen.queryByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    ).not.toBeInTheDocument();
  });

  it('toasts the fork error when the fork handler rejects', async () => {
    const onFork = vi.fn().mockRejectedValue(new Error('fork failed'));
    render(
      <MessageActionBar
        message={createMessage()}
        forkPointMessageId="msg-1"
        onFork={onFork}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', {
        name: 'agent.bubble.actionBar.forkAria',
      }),
    );

    await waitFor(() => {
      expect(vi.mocked(toast.error)).toHaveBeenCalledWith(
        'agent.bubble.actionBar.forkError',
      );
    });
  });
});
