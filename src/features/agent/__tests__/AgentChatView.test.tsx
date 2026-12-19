import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

import type { AgentSessionStateContextValue } from '@/context/agent-session/types';
import type { AgentSession } from '@/models/agent';
import type { SessionRuntimeState } from '@/models/agent-ipc';
import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import { createToolMessagePair } from '@/lib/chat-utils';
import AgentChatView from '../AgentChatView';
import { playbookStartToastId } from '../playbookStartFeedback';

const mocks = vi.hoisted(() => ({
  agentSessionState: undefined as AgentSessionStateContextValue | undefined,
  navigate: vi.fn(),
  routeSessionId: 'session-2' as string | undefined,
  hasSessionContext: true,
  isMobile: false,
  isPortrait: false,
  showSidePanel: false,
  closeShell: vi.fn(),
  activeTab: 'workspace' as 'workspace' | 'planning' | 'processes',
  searchParams: new URLSearchParams(),
  setSearchParams: vi.fn(),
  workflowStatus: 'idle' as 'idle' | 'busy' | 'queued' | 'paused' | 'error',
  injectMessages: vi.fn().mockResolvedValue(undefined),
  appendToolMessages: vi.fn().mockResolvedValue(undefined),
  submit: vi.fn().mockResolvedValue(undefined),
}));

function createBaseRuntimeState(): SessionRuntimeState {
  return {
    sequence: 0,
    phase: 'not_started',
    proxy: {
      exists: false,
      mode: 'none',
      ready: false,
    },
    initialization: {
      result: 'pending',
    },
    servers: [],
  };
}

function createBaseSessionState(): AgentSessionStateContextValue {
  return {
    session: null,
    messages: [],
    isSessionLoading: false,
    isProxyReady: true,
    isLoadingOlderMessages: false,
    hasOlderMessages: false,
    error: null,
    llmError: null,
    retryAfterModelChange: false,
    llmRetry: null,
    workflowStatus: 'idle',
    workflowPhase: 'idle',
    runtimeState: createBaseRuntimeState(),
    preflightTokenMetrics: null,
    initializationStep: null,
    pendingApprovals: [],
    pendingUserPrompt: null,
    executionMode: 'normal',
  };
}

function createSessionState(
  overrides: Partial<AgentSessionStateContextValue> = {},
): AgentSessionStateContextValue {
  const base = createBaseSessionState();
  const merged = {
    ...base,
    ...overrides,
  };
  const isProxyReady =
    overrides.isProxyReady ?? merged.runtimeState.proxy.ready;
  return {
    ...merged,
    isProxyReady,
  };
}

function createMockSession(): AgentSession {
  return {
    id: 'session-1',
    name: 'Session One',
    status: 'idle',
    model: 'gpt-5.4',
    provider: 'openai',
    assistant: {
      id: 'assistant-1',
      name: 'Assistant One',
      systemPrompt: 'You are helpful.',
      allowedBuiltInServiceAliases: [],
      deletionProtected: false,
      createdAt: new Date(),
      updatedAt: new Date(),
    },
    createdAt: new Date(),
    updatedAt: new Date(),
    executionMode: 'normal',
  };
}

vi.mock('react-router-dom', () => ({
  useParams: () => ({ sessionId: mocks.routeSessionId }),
  useSearchParams: () => [mocks.searchParams, mocks.setSearchParams],
  useNavigate: () => mocks.navigate,
}));

vi.mock('@/context/AgentSessionContext', () => ({
  AgentSessionProvider: (props: { children: ReactNode; sessionId: string }) => (
    <>{props.children}</>
  ),
  useOptionalAgentSessionState: () =>
    mocks.hasSessionContext
      ? (mocks.agentSessionState ?? createBaseSessionState())
      : undefined,
  useAgentSessionState: () => mocks.agentSessionState ?? createBaseSessionState(),
}));

vi.mock('@/context/AgentChatContext', () => ({
  AgentChatProvider: ({ children }: { children: ReactNode }) => (
    <div data-testid="chat-provider">{children}</div>
  ),
  useAgentChatActions: () => ({
    injectMessages: mocks.injectMessages,
    appendToolMessages: mocks.appendToolMessages,
    submit: mocks.submit,
  }),
  useAgentChatState: () => ({
    workflowStatus: mocks.workflowStatus,
  }),
}));

vi.mock('@/context/AgentPanelsContext', () => ({
  AgentPanelsProvider: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
  useAgentPanels: () => ({
    isShellOpen: () => mocks.showSidePanel,
    openShell: vi.fn(),
    closeShell: mocks.closeShell,
    toggleShell: vi.fn(),
    activeTab: mocks.activeTab,
    setActiveTab: vi.fn(),
    isPanelOpen: (id: 'workspace' | 'planning' | 'processes') =>
      mocks.showSidePanel && mocks.activeTab === id,
    openPanel: vi.fn(),
    closePanel: vi.fn(),
    togglePanel: vi.fn(),
    closeAllPanels: vi.fn(),
    getLastClosedAt: () => 0,
    hasPanelAttention: () => false,
    markPanelAttention: vi.fn(),
    clearPanelAttention: vi.fn(),
  }),
}));

vi.mock('@/hooks/use-mobile', () => ({
  useIsMobile: () => mocks.isMobile,
  useIsPortrait: () => mocks.isPortrait,
}));

vi.mock('@/hooks/use-settings', () => ({
  useSettings: () => ({
    value: { display: { messageLayout: 'bubble' } },
  }),
}));

vi.mock('../hooks/useAgentResourceAttachment', () => ({
  AgentResourceAttachmentProvider: (props: {
    children: ReactNode;
    sessionId: string;
  }) => <>{props.children}</>,
}));

vi.mock('@/context/AgentFilePreviewContext', () => ({
  AgentFilePreviewProvider: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
}));

vi.mock('../components/AgentFilePreviewHost', () => ({
  AgentFilePreviewHost: () => null,
}));

vi.mock('../components/AgentChatHeader', () => ({
  AgentChatHeader: () => <div>mock-header</div>,
}));

vi.mock('../components/AgentChatStatusBar', () => ({
  AgentChatStatusBar: () => <div>mock-status-bar</div>,
}));

vi.mock('../components/AgentChatMessages', () => ({
  AgentChatMessages: () => <div>mock-messages</div>,
}));

vi.mock('../components/AgentChatInput', () => ({
  AgentChatInput: () => <div>mock-input</div>,
}));

vi.mock('../components/AgentChatAttachedFiles', () => ({
  AgentChatAttachedFiles: () => <div>mock-attached-files</div>,
}));

vi.mock('../components/ComposerBusyTipStrip', () => ({
  ComposerBusyTipStrip: () => null,
}));

vi.mock('../components/AgentSidePanelShell', async () => {
  const { useAgentPanels } = await import('@/context/AgentPanelsContext');
  return {
    AgentSidePanelShell: () => {
      const { closeShell } = useAgentPanels();
      return (
        <div>
          <div>mock-side-panel-shell</div>
          <button
            type="button"
            aria-label="Close agent panels"
            onClick={closeShell}
          >
            mock-shell-close
          </button>
        </div>
      );
    },
  };
});

vi.mock('../components/AgentPlanningUpdates', () => ({
  AgentPlanningUpdates: () => <div>mock-planning-updates</div>,
}));

vi.mock('../components/AgentProcessAttentionUpdates', () => ({
  AgentProcessAttentionUpdates: () => null,
}));

vi.mock('@/components/ui/sheet', () => ({
  Sheet: ({
    children,
    open,
  }: {
    children: ReactNode;
    open: boolean;
    onOpenChange?: (open: boolean) => void;
  }) => <div data-testid={open ? 'sheet-open' : 'sheet-closed'}>{children}</div>,
  SheetContent: ({
    children,
    side,
    className,
  }: {
    children: ReactNode;
    side: string;
    className?: string;
  }) => (
    <div data-testid={`sheet-content-${side}`} className={className}>
      {children}
    </div>
  ),
  SheetHeader: ({ children }: { children: ReactNode }) => <>{children}</>,
  SheetTitle: ({ children }: { children: ReactNode }) => <>{children}</>,
  SheetDescription: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

vi.mock('@/components/ui/LoadingSpinner', () => ({
  default: ({ label }: { label?: string }) => <div>{label ?? 'spinner'}</div>,
}));

vi.mock('@/lib/backend/agent-commands', () => ({
  agentCallBuiltinTool: vi.fn(),
}));

vi.mock('@/lib/chat-utils', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/chat-utils')>();
  return {
    ...actual,
    createToolMessagePair: vi.fn(),
  };
});

vi.mock('@paralleldrive/cuid2', () => ({
  createId: () => 'tool-call-id',
}));

// #3587 B-15: count how often the lazy UserPromptDialog chunk is imported.
// The factory runs on the first dynamic import — the preload effect in
// AgentChatView triggers it as soon as a prompt is pending.
const dialogChunk = vi.hoisted(() => ({ loads: 0 }));
vi.mock('../components/UserPromptDialog', () => {
  dialogChunk.loads += 1;
  return {
    default: () => <div data-testid="user-prompt-dialog" />,
  };
});

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  },
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
}));

describe('AgentChatView', () => {
  beforeEach(() => {
    mocks.agentSessionState = createSessionState();
    mocks.navigate = vi.fn();
    mocks.routeSessionId = 'session-2';
    mocks.hasSessionContext = true;
    mocks.isMobile = false;
    mocks.isPortrait = false;
    mocks.showSidePanel = false;
    mocks.closeShell = vi.fn();
    mocks.activeTab = 'workspace';
    mocks.searchParams = new URLSearchParams();
    mocks.setSearchParams = vi.fn();
    mocks.workflowStatus = 'idle';
    mocks.injectMessages = vi.fn().mockResolvedValue(undefined);
    mocks.appendToolMessages = vi.fn().mockResolvedValue(undefined);
    mocks.submit = vi.fn().mockResolvedValue(undefined);
    vi.mocked(agentCallBuiltinTool).mockReset();
    vi.mocked(createToolMessagePair).mockReset();
    vi.mocked(toast.loading).mockClear();
    vi.mocked(toast.success).mockClear();
    vi.mocked(toast.warning).mockClear();
    vi.mocked(toast.error).mockClear();
    vi.mocked(toast.dismiss).mockClear();
  });

  it('shows the blocking loader when there is no hydrated session yet', () => {
    mocks.agentSessionState = createSessionState({
      isSessionLoading: true,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'hydrating',
      },
      initializationStep: {
        step: 'Opening session',
        status: 'running' as const,
      },
    });

    render(<AgentChatView />);

    expect(screen.getAllByText('Loading session...')).not.toHaveLength(0);
    expect(screen.queryByText('mock-messages')).not.toBeInTheDocument();
  });

  // #3587 B-15: the lazy dialog chunk loads as soon as a prompt becomes
  // pending, so the first open cannot show a frame with no dialog while the
  // Suspense fallback (null) waits for the chunk.
  it('preloads the lazy user-prompt dialog chunk when a prompt is pending', async () => {
    const loadsBefore = dialogChunk.loads;
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
      pendingUserPrompt: {
        requestId: 'req-preload',
        kind: 'secret',
        payload: {
          kind: 'secret',
          variableName: 'GITHUB_TOKEN',
          label: 'GitHub token for this repo',
          reuseNote: 'This value is reused for this session.',
        },
        createdAt: '2026-12-18T00:00:00.000Z',
      },
    });

    render(<AgentChatView />);

    await waitFor(() => {
      expect(dialogChunk.loads).toBeGreaterThan(loadsBefore);
    });
  });

  it('renders alert semantics and retry/back recovery actions when session start fails', async () => {
    // #3561: the failed blocking loader is no longer a dead end — the error
    // block announces itself (role="alert") and offers session-level retry
    // (agent_resume_session) and back-to-sessions actions.
    mocks.agentSessionState = createSessionState({
      isSessionLoading: true,
      session: createMockSession(),
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'failed',
        initialization: {
          result: 'failed',
          error: 'Docker failed to start',
        },
      },
    });

    render(<AgentChatView />);

    expect(screen.getByRole('alert')).toHaveTextContent(
      'Docker failed to start',
    );

    fireEvent.click(
      screen.getByRole('button', { name: /Back to sessions/i }),
    );
    expect(mocks.navigate).toHaveBeenCalledWith('/agent');

    fireEvent.click(
      screen.getByRole('button', { name: /Retry session start/i }),
    );
    // The global test setup mocks the Tauri invoke spy on window.
    const tauriInvoke = (
      window as unknown as {
        __TAURI_INTERNALS__: { invoke: ReturnType<typeof vi.fn> };
      }
    ).__TAURI_INTERNALS__.invoke;
    await waitFor(() => {
      // The @tauri-apps invoke wrapper passes a trailing undefined options
      // argument through to the internals spy.
      expect(tauriInvoke).toHaveBeenCalledWith(
        'agent_resume_session',
        { sessionId: 'session-1' },
        undefined,
      );
    });
  });

  it('keeps the retry action when the session row never hydrated', async () => {
    // #3561: the blocking loader also shows when `session` is null (the row
    // has not loaded yet). Retry needs an id to resume, so it falls back to
    // the route param — otherwise the button vanishes exactly when the
    // session failed to come up.
    mocks.agentSessionState = createSessionState({
      isSessionLoading: true,
      session: null,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'failed',
        initialization: { result: 'failed' },
      },
    });

    render(<AgentChatView />);

    expect(screen.getByRole('alert')).toHaveTextContent('Loading session...');

    fireEvent.click(
      screen.getByRole('button', { name: /Retry session start/i }),
    );
    const tauriInvoke = (
      window as unknown as {
        __TAURI_INTERNALS__: { invoke: ReturnType<typeof vi.fn> };
      }
    ).__TAURI_INTERNALS__.invoke;
    await waitFor(() => {
      expect(tauriInvoke).toHaveBeenCalledWith(
        'agent_resume_session',
        { sessionId: 'session-2' },
        undefined,
      );
    });
  });

  it('keeps the current chat mounted while the next session is hydrating', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
      isSessionLoading: true,
      isProxyReady: false,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'hydrating',
      },
      initializationStep: {
        step: 'Opening session',
        status: 'running' as const,
      },
    });

    render(<AgentChatView />);

    expect(screen.getByText('mock-messages')).toBeInTheDocument();
    expect(screen.getByText('mock-header')).toBeInTheDocument();
    expect(screen.getByTestId('chat-provider')).toBeInTheDocument();
    expect(toast.loading).not.toHaveBeenCalled();
  });

  it('shows discovery loading toast during proxy initialization', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
      isSessionLoading: false,
      isProxyReady: false,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'initializing',
        servers: [
          {
            name: 'arxiv',
            transport: 'stdio',
            status: 'connecting',
            toolCount: 0,
          },
          {
            name: 'exa',
            transport: 'http',
            status: 'discovering_tools',
            toolCount: 0,
          },
        ],
        initialization: {
          result: 'pending',
          currentStep: 'Loading MCP: arxiv, exa (0/2)',
        },
      },
      initializationStep: {
        step: 'Loading MCP: arxiv, exa (0/2)',
        status: 'running' as const,
      },
    });

    render(<AgentChatView />);

    expect(screen.getByText('mock-messages')).toBeInTheDocument();
    expect(screen.queryByTestId('mcp-server-status-list')).not.toBeInTheDocument();
    expect(toast.loading).toHaveBeenCalledWith(
      'Loading MCP: arxiv, exa (0/2)',
      expect.objectContaining({ id: 'mcp-discovery:session-1' }),
    );
  });

  it('shows partial discovery warning toast without top banner', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
      isProxyReady: true,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'degraded',
        proxy: {
          exists: true,
          mode: 'configured',
          ready: true,
        },
        servers: [
          {
            name: 'arxiv',
            transport: 'stdio',
            status: 'failed',
            toolCount: 0,
            error: 'stdio spawn timed out',
          },
          {
            name: 'exa',
            transport: 'http',
            status: 'ready',
            toolCount: 4,
          },
        ],
        initialization: {
          result: 'partial',
          currentStep: 'MCP partial: arxiv failed (1/2 ready)',
          error: '1 of 2 MCP servers failed',
        },
      },
    });

    render(<AgentChatView />);

    expect(screen.getByText('mock-messages')).toBeInTheDocument();
    expect(toast.warning).toHaveBeenCalledWith(
      '1 tool server did not start',
      expect.objectContaining({ duration: 8000 }),
    );
    expect(
      screen.queryByText('1 tool server did not start'),
    ).not.toBeInTheDocument();
  });

  it('shows success discovery toast when MCP is ready', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
      isProxyReady: true,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'ready',
        proxy: {
          exists: true,
          mode: 'configured',
          ready: true,
        },
        servers: [
          {
            name: 'exa',
            transport: 'http',
            status: 'ready',
            toolCount: 4,
          },
        ],
        initialization: {
          result: 'success',
          currentStep: 'MCP ready: exa',
        },
      },
    });

    render(<AgentChatView />);

    expect(screen.getByText('mock-messages')).toBeInTheDocument();
    expect(screen.queryByText('MCP servers ready')).not.toBeInTheDocument();
    expect(toast.success).toHaveBeenCalledWith(
      'MCP servers ready',
      expect.objectContaining({ duration: 2500 }),
    );
  });
  it('renders the desktop side panel shell on the right', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    expect(screen.getByText('mock-side-panel-shell')).toBeInTheDocument();
    expect(screen.queryByTestId('sheet-content-left')).not.toBeInTheDocument();
    expect(screen.queryByTestId('sheet-content-right')).not.toBeInTheDocument();
  });

  it('renders the composer inside the chat body with a plain gutter (no inset workaround)', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    const chatBody = screen.getByTestId('agent-chat-body');
    const composer = screen
      .getByText('mock-input')
      .closest<HTMLElement>('div.pl-4');

    expect(composer).not.toBeNull();
    expect(chatBody).toContainElement(composer as HTMLElement);
    expect(chatBody).toHaveClass('group/chat-body');
    expect(composer).toHaveClass('pl-4', 'pr-4', 'pb-4');
    expect(composer).not.toHaveClass('transition-[padding-right]');
    expect(
      chatBody.style.getPropertyValue('--agent-side-panel-inset'),
    ).toBe('');
  });

  it('pushes the chat column with a flex-sibling rail in landscape', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    const chatBody = screen.getByTestId('agent-chat-body');
    const rail = screen.getByTestId('desktop-panel-rail');
    expect(chatBody).toContainElement(rail);
    expect(rail).toHaveClass('shrink-0');
    expect(rail).not.toHaveClass('absolute');
    expect(rail.style.width).toBe('320px');
    expect(screen.queryByTestId('sheet-content-right')).not.toBeInTheDocument();
  });

  it('anchors the resize handle inside the panel rail (#3556)', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    const rail = screen.getByTestId('desktop-panel-rail');
    const handle = screen.getByTestId('panel-resize-handle');
    // The handle's absolute positioning must resolve against the rail (the
    // chat/rail boundary), not the chat-body container: the rail is the
    // nearest positioned ancestor.
    expect(rail).toContainElement(handle);
    expect(rail).toHaveClass('relative');
    // The handle sits inside the rail's left edge (no -translate-x-1/2) so
    // the rail's overflow-hidden cannot clip it, and its focus ring is inset
    // so the rail cannot clip that either.
    expect(handle).toHaveClass('left-0');
    expect(handle).not.toHaveClass('-translate-x-1/2');
    expect(handle).toHaveClass('focus-visible:ring-inset');
  });

  it('overlays messages and composer with the sheet in portrait', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.isPortrait = true;
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    expect(screen.getByTestId('sheet-content-right')).toBeInTheDocument();
    expect(
      screen.queryByTestId('desktop-panel-rail'),
    ).not.toBeInTheDocument();
  });

  it('renders the mobile side panel shell inside a right sheet', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.isMobile = true;
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    expect(screen.getByTestId('sheet-content-right')).toBeInTheDocument();
    expect(screen.queryByTestId('sheet-content-left')).not.toBeInTheDocument();
    expect(screen.getByText('mock-side-panel-shell')).toBeInTheDocument();
  });

  it('hides the sheet built-in close button and drops the top padding band on mobile', () => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.isMobile = true;
    mocks.showSidePanel = true;

    render(<AgentChatView />);

    const sheetContent = screen.getByTestId('sheet-content-right');
    expect(sheetContent).toHaveClass('[&>button]:hidden');
    expect(sheetContent.querySelector('.pt-12')).toBeNull();
  });



  it('records selectPlaybook then submits to start the LLM turn', async () => {
    const playbookId = 'playbook-1';
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.searchParams = new URLSearchParams(`playbookId=${playbookId}`);
    mocks.workflowStatus = 'idle';

    vi.mocked(agentCallBuiltinTool).mockResolvedValue({
      content: [{ type: 'text', text: 'selected' }],
    });
    vi.mocked(createToolMessagePair).mockReturnValue([
      { id: 'tc', role: 'assistant' },
      { id: 'tr', role: 'tool' },
    ] as never);

    render(<AgentChatView />);

    expect(screen.getByTestId('playbook-launch-pending')).toHaveTextContent(
      'Starting playbook…',
    );
    expect(toast.loading).toHaveBeenCalledWith(
      'Starting playbook…',
      expect.objectContaining({ id: playbookStartToastId(playbookId) }),
    );

    await waitFor(() => {
      expect(agentCallBuiltinTool).toHaveBeenCalledWith(
        'session-1',
        'playbook__selectPlaybook',
        { id: playbookId },
      );
    });

    await waitFor(() => {
      expect(mocks.appendToolMessages).toHaveBeenCalled();
    });

    await waitFor(() => {
      expect(mocks.submit).toHaveBeenCalled();
    });

    expect(mocks.injectMessages).not.toHaveBeenCalled();

    await waitFor(() => {
      expect(toast.success).toHaveBeenCalledWith(
        'Playbook started automatically',
        expect.objectContaining({ id: playbookStartToastId(playbookId) }),
      );
    });

    await waitFor(() => {
      expect(
        screen.queryByTestId('playbook-launch-pending'),
      ).not.toBeInTheDocument();
    });
  });

  it('still submits playbook kickoff when the session is already busy', async () => {
    const playbookId = 'playbook-busy';
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.searchParams = new URLSearchParams(`playbookId=${playbookId}`);
    mocks.workflowStatus = 'busy';

    vi.mocked(agentCallBuiltinTool).mockResolvedValue({
      content: [{ type: 'text', text: 'selected' }],
    });
    vi.mocked(createToolMessagePair).mockReturnValue([
      { id: 'tc', role: 'assistant' },
      { id: 'tr', role: 'tool' },
    ] as never);

    render(<AgentChatView />);

    await waitFor(() => {
      expect(mocks.submit).toHaveBeenCalled();
    });
    expect(mocks.appendToolMessages).toHaveBeenCalled();
    expect(mocks.injectMessages).not.toHaveBeenCalled();
  });

  // #3563: the two dead-end failure views are centered empty-states with
  // visible escape actions (icon + cause + Back/Retry) instead of bare text.
  // jsdom's location.reload is non-configurable, so the whole location
  // object is swapped for a prototype-chained stub and restored after.
  function stubLocationReload() {
    const reload = vi.fn();
    const descriptor = Object.getOwnPropertyDescriptor(window, 'location');
    const stub = Object.create(window.location);
    // defineProperty shadows the inherited non-writable reload; Object.assign
    // would walk the prototype chain and throw in strict mode.
    Object.defineProperty(stub, 'reload', {
      value: reload,
      writable: true,
      configurable: true,
      enumerable: true,
    });
    Object.defineProperty(window, 'location', {
      configurable: true,
      writable: true,
      value: stub,
    });
    return {
      reload,
      restore: () => Object.defineProperty(window, 'location', descriptor!),
    };
  }

  it('renders the session-not-found empty-state with working back and retry', () => {
    mocks.agentSessionState = createSessionState({ session: null });

    render(<AgentChatView />);

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Session not found or failed to load.');
    fireEvent.click(screen.getByRole('button', { name: 'Back to sessions' }));
    expect(mocks.navigate).toHaveBeenCalledWith('/agent');
    const { reload, restore } = stubLocationReload();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(reload).toHaveBeenCalledTimes(1);
    restore();
  });

  it('renders the context-unavailable empty-state with working back and retry', () => {
    mocks.hasSessionContext = false;
    mocks.routeSessionId = undefined;

    render(<AgentChatView />);

    const alert = screen.getByRole('alert');
    expect(alert).toHaveTextContent('Session context is unavailable.');
    fireEvent.click(screen.getByRole('button', { name: 'Back to sessions' }));
    expect(mocks.navigate).toHaveBeenCalledWith('/agent');
    const { reload, restore } = stubLocationReload();
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(reload).toHaveBeenCalledTimes(1);
    restore();
  });
});
