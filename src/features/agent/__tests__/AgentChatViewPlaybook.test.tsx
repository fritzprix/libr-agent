/**
 * AgentChatView playbook kickoff (#3682 split of the 889-line
 * `AgentChatView.test.tsx`): selectPlaybook-then-submit and the
 * already-busy path. The mock preamble below is a verbatim copy of the
 * former monolith's setup; test bodies are unchanged.
 */
import { render, screen, waitFor } from '@testing-library/react';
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

describe('AgentChatView playbook start', () => {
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
});
