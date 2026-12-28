import type { ReactNode } from 'react';
import { vi } from 'vitest';
import type { AgentSessionStateContextValue } from '@/context/agent-session/types';
import type { AgentSession } from '@/models/agent';
import type { SessionRuntimeState } from '@/models/agent-ipc';

/**
 * Shared test kit for the AgentChatView suites (#3682 split, gatekeeper G1.1 on #3709).
 *
 * Holds the hoisted mock state, the session/runtime builders and one factory per
 * mocked module. Each suite keeps its own one-line `vi.mock(spec, factory)` calls so
 * vitest still registers the mocks for that file; everything the four suites used to
 * copy verbatim lives here once.
 */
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

export function createBaseRuntimeState(): SessionRuntimeState {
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
    isSessionOpening: false,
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

export function createSessionState(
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

export function createMockSession(): AgentSession {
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

// #3587 B-15: count how often the lazy UserPromptDialog chunk is imported.
// The factory runs on the first dynamic import — the preload effect in
// AgentChatView triggers it as soon as a prompt is pending.
const dialogChunk = vi.hoisted(() => ({ loads: 0 }));

export { mocks, dialogChunk };

/** Mock for `react-router-dom`. */
export const reactRouterDomMock = () => ({
  useParams: () => ({ sessionId: mocks.routeSessionId }),
  useSearchParams: () => [mocks.searchParams, mocks.setSearchParams],
  useNavigate: () => mocks.navigate,
});

/** Mock for `@/context/AgentSessionContext`. */
export const agentSessionContextMock = () => ({
  AgentSessionProvider: (props: { children: ReactNode; sessionId: string }) => (
    <>{props.children}</>
  ),
  useOptionalAgentSessionState: () =>
    mocks.hasSessionContext
      ? (mocks.agentSessionState ?? createBaseSessionState())
      : undefined,
  useAgentSessionState: () =>
    mocks.agentSessionState ?? createBaseSessionState(),
});

/** Mock for `@/context/AgentChatContext`. */
export const agentChatContextMock = () => ({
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
});

/** Mock for `@/context/AgentPanelsContext`. */
export const agentPanelsContextMock = () => ({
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
});

/** Mock for `@/hooks/use-mobile`. */
export const useMobileMock = () => ({
  useIsMobile: () => mocks.isMobile,
  useIsPortrait: () => mocks.isPortrait,
});

/** Mock for `@/hooks/use-settings`. */
export const useSettingsMock = () => ({
  useSettings: () => ({
    value: { display: { messageLayout: 'bubble' } },
  }),
});

/** Mock for `../hooks/useAgentResourceAttachment`. */
export const useAgentResourceAttachmentMock = () => ({
  AgentResourceAttachmentProvider: (props: {
    children: ReactNode;
    sessionId: string;
  }) => <>{props.children}</>,
});

/** Mock for `@/context/AgentFilePreviewContext`. */
export const agentFilePreviewContextMock = () => ({
  AgentFilePreviewProvider: ({ children }: { children: ReactNode }) => (
    <>{children}</>
  ),
});

/** Mock for `../components/AgentFilePreviewHost`. */
export const agentFilePreviewHostMock = () => ({
  AgentFilePreviewHost: () => null,
});

/** Mock for `../components/AgentChatHeader`. */
export const agentChatHeaderMock = () => ({
  AgentChatHeader: () => <div>mock-header</div>,
});

/** Mock for `../components/AgentChatStatusBar`. */
export const agentChatStatusBarMock = () => ({
  AgentChatStatusBar: () => <div>mock-status-bar</div>,
});

/** Mock for `../components/AgentChatMessages`. */
export const agentChatMessagesMock = () => ({
  AgentChatMessages: () => <div>mock-messages</div>,
});

/** Mock for `../components/AgentChatInput`. */
export const agentChatInputMock = () => ({
  AgentChatInput: () => <div>mock-input</div>,
});

/** Mock for `../components/AgentChatAttachedFiles`. */
export const agentChatAttachedFilesMock = () => ({
  AgentChatAttachedFiles: () => <div>mock-attached-files</div>,
});

/** Mock for `../components/ComposerBusyTipStrip`. */
export const composerBusyTipStripMock = () => ({
  ComposerBusyTipStrip: () => null,
});

/** Mock for `../components/AgentSidePanelShell`. */
export const agentSidePanelShellMock = async () => {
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
};

/** Mock for `../components/AgentPlanningUpdates`. */
export const agentPlanningUpdatesMock = () => ({
  AgentPlanningUpdates: () => <div>mock-planning-updates</div>,
});

/** Mock for `../components/AgentProcessAttentionUpdates`. */
export const agentProcessAttentionUpdatesMock = () => ({
  AgentProcessAttentionUpdates: () => null,
});

/** Mock for `@/components/ui/sheet`. */
export const sheetMock = () => ({
  Sheet: ({
    children,
    open,
  }: {
    children: ReactNode;
    open: boolean;
    onOpenChange?: (open: boolean) => void;
  }) => (
    <div data-testid={open ? 'sheet-open' : 'sheet-closed'}>{children}</div>
  ),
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
});

/** Mock for `@/components/ui/LoadingSpinner`. */
export const loadingSpinnerMock = () => ({
  default: ({ label }: { label?: string }) => <div>{label ?? 'spinner'}</div>,
});

/** Mock for `@/lib/backend/agent-commands`. */
export const agentCommandsMock = () => ({
  agentCallBuiltinTool: vi.fn(),
});

/** Mock for `@/lib/chat-utils`. */
export const chatUtilsMock = async (
  importOriginal: () => Promise<unknown>,
): Promise<Record<string, unknown>> => {
  const actual = (await importOriginal()) as Record<string, unknown>;
  return {
    ...actual,
    createToolMessagePair: vi.fn(),
  };
};

/** Mock for `@paralleldrive/cuid2`. */
export const cuid2Mock = () => ({
  createId: () => 'tool-call-id',
});

/** Mock for `../components/UserPromptDialog`. */
export const userPromptDialogMock = () => {
  dialogChunk.loads += 1;
  return {
    default: () => <div data-testid="user-prompt-dialog" />,
  };
};

/** Mock for `sonner`. */
export const sonnerMock = () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    warning: vi.fn(),
    loading: vi.fn(),
    dismiss: vi.fn(),
  },
});

/** Mock for `@/lib/logger`. */
export const loggerMock = () => ({
  getLogger: () => ({
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
  }),
});
