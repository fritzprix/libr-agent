import { act, fireEvent, render, screen } from '@testing-library/react';
import '@testing-library/jest-dom';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { SessionRuntimeServerState } from '@/models/agent-ipc';
import { StatusBarToolsControl } from '../StatusBarToolsControl';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
  toastError: vi.fn(),
  servers: [] as SessionRuntimeServerState[],
  sessionId: 'sess-1' as string | undefined,
  tools: [] as { name: string }[],
  toolsLoading: false,
  toolsError: null as string | null,
  toolOverrideActive: false,
}));

vi.mock('sonner', () => ({ toast: { error: mocks.toastError } }));

vi.mock('@/lib/backend/core', () => ({ safeInvoke: mocks.safeInvoke }));

// Render tooltip content inline so tests can assert on it without hover.
// Forward side/align as data attributes so placement assertions work (#3738).
vi.mock('@/components/ui', () => ({
  Tooltip: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipTrigger: ({ children }: { children: ReactNode }) => <>{children}</>,
  TooltipContent: ({
    children,
    side,
    align,
  }: {
    children: ReactNode;
    side?: string;
    align?: string;
  }) => (
    <div role="tooltip" data-side={side} data-align={align}>
      {children}
    </div>
  ),
}));

vi.mock('@/context/AgentSessionContext', () => ({
  useAgentSessionState: () => ({
    session: mocks.sessionId
      ? { id: mocks.sessionId, toolOverrideActive: mocks.toolOverrideActive }
      : null,
    runtimeState: { servers: mocks.servers },
  }),
}));

vi.mock('@/features/agent/hooks/useSessionAgentTools', () => ({
  useSessionAgentTools: () => ({
    availableTools: mocks.tools,
    isLoading: mocks.toolsLoading,
    error: mocks.toolsError,
  }),
}));

vi.mock('../../AgentToolsModal', () => ({ default: () => null }));

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    // Echo interpolation params so label/tooltip assertions can check the counts
    // the component passes (#3464).
    t: (key: string, params?: Record<string, number>) =>
      params ? `${key}|${JSON.stringify(params)}` : key,
  }),
}));

const server = (
  name: string,
  status: SessionRuntimeServerState['status'],
  error?: string,
): SessionRuntimeServerState => ({
  name,
  transport: 'stdio',
  status,
  toolCount: 0,
  ...(error !== undefined ? { error } : {}),
});

describe('StatusBarToolsControl external MCP marker', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
    mocks.sessionId = 'sess-1';
    mocks.servers = [];
    mocks.tools = [];
    mocks.toolsLoading = false;
    mocks.toolsError = null;
    mocks.toolOverrideActive = false;
  });

  it('omits the marker when only builtin tools are present', () => {
    mocks.tools = [{ name: 'planning__addScratchpad' }];
    render(<StatusBarToolsControl />);
    expect(
      screen.queryByTestId('status-bar-mcp-tools-present'),
    ).not.toBeInTheDocument();
  });

  it('renders the marker when at least one external tool is present', () => {
    mocks.tools = [
      { name: 'planning__addScratchpad' },
      { name: 'ci-mock-mcp__echo' },
    ];
    render(<StatusBarToolsControl />);
    expect(
      screen.getByTestId('status-bar-mcp-tools-present'),
    ).toBeInTheDocument();
  });
});

describe('StatusBarToolsControl retry', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
    mocks.sessionId = 'sess-1';
    mocks.servers = [];
    mocks.tools = [];
    mocks.toolsLoading = false;
    mocks.toolsError = null;
    mocks.toolOverrideActive = false;
  });

  it('offers no retry when no server failed', () => {
    mocks.servers = [server('ok', 'ready'), server('slow', 'timed_out')];
    render(<StatusBarToolsControl />);
    expect(
      screen.queryByTestId('retry-failed-mcp-servers'),
    ).not.toBeInTheDocument();
  });

  it('retries every failed server of an active session, not timed-out ones', async () => {
    mocks.servers = [
      server('a', 'failed'),
      server('b', 'failed'),
      server('slow', 'timed_out'),
    ];
    render(<StatusBarToolsControl />);

    await act(async () => {
      fireEvent.click(screen.getByTestId('retry-failed-mcp-servers'));
    });

    expect(mocks.safeInvoke).toHaveBeenCalledTimes(2);
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 'sess-1',
      serverName: 'a',
    });
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 'sess-1',
      serverName: 'b',
    });
  });

  it('tells the user when a retry is rejected instead of leaving it unhandled', async () => {
    mocks.servers = [server('a', 'failed')];
    mocks.safeInvoke.mockRejectedValue(new Error('no proxy for session'));
    render(<StatusBarToolsControl />);

    await act(async () => {
      fireEvent.click(screen.getByTestId('retry-failed-mcp-servers'));
    });

    expect(mocks.toastError).toHaveBeenCalledWith('no proxy for session');
  });

  it('lists each failed server and its error in the retry tooltip', () => {
    mocks.servers = [
      server('a', 'failed', 'connection refused'),
      server('b', 'failed', 'HTTP 503'),
      server('slow', 'timed_out', 'still starting'),
    ];
    render(<StatusBarToolsControl />);

    const tooltips = screen.getAllByRole('tooltip');
    expect(
      tooltips.some(
        (tooltip) =>
          tooltip.textContent?.includes('a: connection refused') &&
          tooltip.textContent?.includes('b: HTTP 503') &&
          !tooltip.textContent?.includes('slow'),
      ),
    ).toBe(true);
  });

  it('cuts a long error at 200 characters in the retry tooltip', () => {
    mocks.servers = [server('a', 'failed', 'x'.repeat(250))];
    render(<StatusBarToolsControl />);

    const tooltips = screen.getAllByRole('tooltip');
    expect(
      tooltips.some((tooltip) =>
        tooltip.textContent?.includes(`${'x'.repeat(200)}…`),
      ),
    ).toBe(true);
    expect(
      tooltips.some((tooltip) => tooltip.textContent?.includes('x'.repeat(250))),
    ).toBe(false);
  });
});

describe('StatusBarToolsControl count label', () => {
  const builtinTool = (tool: string) => ({ name: `planning__${tool}` });
  const externalTool = (tool: string) => ({ name: `github__${tool}` });

  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
    mocks.sessionId = 'sess-1';
    mocks.servers = [];
    mocks.tools = [];
    mocks.toolsLoading = false;
    mocks.toolsError = null;
    mocks.toolOverrideActive = false;
  });

  it('shows a single unambiguous count when no external tool is active', () => {
    mocks.tools = [builtinTool('addScratchpad'), builtinTool('listNotes')];
    render(<StatusBarToolsControl />);

    const button = screen.getAllByRole('button')[0];
    expect(button.textContent).toContain(
      'agent.statusBar.toolsCount|{"count":2}',
    );
    // The old label repeated the total as the builtin count and showed a bare (0).
    expect(button.textContent).not.toContain('builtinCount');
    expect(button.textContent).not.toContain('mcpCount');
  });

  it('names the MCP contribution only when external tools exist', () => {
    mocks.tools = [
      builtinTool('addScratchpad'),
      builtinTool('listNotes'),
      externalTool('search_code'),
    ];
    render(<StatusBarToolsControl />);

    const button = screen.getAllByRole('button')[0];
    expect(button.textContent).toContain(
      'agent.statusBar.toolsCountWithMcp|{"count":3,"mcpCount":1}',
    );
  });

  it('breaks the count down by built-in and external in the tooltip', () => {
    mocks.tools = [builtinTool('addScratchpad'), externalTool('search_code')];
    render(<StatusBarToolsControl />);

    const toolsTooltip = screen.getAllByRole('tooltip')[0];
    expect(toolsTooltip.textContent).toContain(
      'agent.statusBar.toolsBreakdown|{"builtinCount":1,"mcpCount":1}',
    );
    expect(toolsTooltip.textContent).toContain(
      'agent.statusBar.viewToolsTitle',
    );
  });

  it('hides the breakdown while tools are still loading', () => {
    mocks.toolsLoading = true;
    render(<StatusBarToolsControl />);

    const button = screen.getAllByRole('button')[0];
    expect(button.textContent).toContain('agent.statusBar.loadingTools');

    const toolsTooltip = screen.getAllByRole('tooltip')[0];
    expect(toolsTooltip.textContent).not.toContain('toolsBreakdown');
    expect(toolsTooltip.textContent).toContain('agent.statusBar.viewToolsTitle');
  });

  it('keeps the error message as the tooltip when loading failed', () => {
    mocks.toolsError = 'backend unavailable';
    render(<StatusBarToolsControl />);

    const toolsTooltip = screen.getAllByRole('tooltip')[0];
    expect(toolsTooltip.textContent).toContain('backend unavailable');
    expect(toolsTooltip.textContent).not.toContain('toolsBreakdown');
  });

  it('uses soft-pill chrome and muted tool count by default (#3532)', () => {
    mocks.tools = [{ name: 'planning__addScratchpad' }];
    render(<StatusBarToolsControl />);

    const button = screen.getByTestId('tools-count-button');
    const pill = button.closest('div');
    expect(pill?.className).toContain('rounded-lg');
    expect(pill?.className).toContain('bg-muted/50');
    expect(pill?.className).toContain('border-border/40');
    expect(button.className).toContain('text-muted-foreground');
    expect(button.className).not.toContain('text-success');
  });

  // #3522: the status bar is visible while the drawer is closed, so it has to
  // carry the override hint as well.
  it('shows the tool override indicator only when the session has an override', () => {
    const { unmount } = render(<StatusBarToolsControl />);
    expect(
      screen.queryByTestId('status-bar-tool-override-indicator'),
    ).not.toBeInTheDocument();
    unmount();

    mocks.toolOverrideActive = true;
    render(<StatusBarToolsControl />);
    expect(
      screen.getByTestId('status-bar-tool-override-indicator'),
    ).toBeInTheDocument();
  });
});

// #3738: the tools pill sits on the right end of the status bar directly
// beneath the session header's action icons, so its tooltips must open below
// the bar instead of covering those actions.
describe('StatusBarToolsControl tooltip placement (#3738)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
    mocks.sessionId = 'sess-1';
    mocks.servers = [];
    mocks.tools = [];
    mocks.toolsLoading = false;
    mocks.toolsError = null;
    mocks.toolOverrideActive = false;
  });

  it('opens every tooltip below the status bar, aligned to the end', () => {
    // Render all three tooltips: tools count (always), tool override
    // indicator, and the retry failed MCP servers tooltip.
    mocks.tools = [{ name: 'planning__addScratchpad' }];
    mocks.toolOverrideActive = true;
    mocks.servers = [server('a', 'failed', 'connection refused')];
    render(<StatusBarToolsControl />);

    const tooltips = screen.getAllByRole('tooltip');
    expect(tooltips).toHaveLength(3);
    for (const tooltip of tooltips) {
      expect(tooltip).toHaveAttribute('data-side', 'bottom');
      expect(tooltip).toHaveAttribute('data-align', 'end');
    }
  });
});
