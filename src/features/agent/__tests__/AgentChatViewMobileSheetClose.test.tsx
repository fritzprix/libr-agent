/**
 * #3331 (gatekeeper G1.1 on PR #3351): the mobile sheet close must exercise
 * the real close path end to end — the real `AgentSidePanelShell` close
 * button, the real `AgentPanelsProvider.closeShell`, and the real `Sheet`
 * unmounting its content when `open` transitions to `false`. Only the heavy
 * tab panel contents and transport-adjacent modules are mocked; the panels
 * context, the side-panel shell, and the sheet primitives stay real.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import type { ReactNode } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import type { AgentSessionStateContextValue } from '@/context/agent-session/types';
import type { AgentSession } from '@/models/agent';
import type { SessionRuntimeState } from '@/models/agent-ipc';
import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import AgentChatView, {
  MOBILE_SHEET_COMPOSER_GUTTER_CLASS,
} from '../AgentChatView';

// Mock ResizeObserver for Radix UI (Tooltip/Popper) — jsdom has none.
global.ResizeObserver = class ResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
};

const mocks = vi.hoisted(() => ({
  agentSessionState: undefined as AgentSessionStateContextValue | undefined,
  isMobile: true,
  isPortrait: false,
  searchParams: new URLSearchParams(),
  setSearchParams: vi.fn(),
  navigate: vi.fn(),
  injectMessages: vi.fn(),
  appendToolMessages: vi.fn(),
  submit: vi.fn(),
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
  useParams: () => ({ sessionId: 'session-2' }),
  useSearchParams: () => [mocks.searchParams, mocks.setSearchParams],
  // #3561: AgentChatView now imports useNavigate for the failed-state
  // "Back to sessions" action, so the mock must define it.
  useNavigate: () => mocks.navigate,
}));

// The panels context, the side-panel shell, and the sheet primitives are NOT
// mocked here: this file exists to drive the real close path.
vi.mock('@/context/AgentSessionContext', () => ({
  AgentSessionProvider: (props: { children: ReactNode; sessionId: string }) => (
    <>{props.children}</>
  ),
  useOptionalAgentSessionState: () =>
    mocks.agentSessionState ?? createBaseSessionState(),
  useAgentSessionState: () => mocks.agentSessionState ?? createBaseSessionState(),
  useAgentSessionActions: () => ({ resetSessionToolOverride: vi.fn() }),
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
    workflowStatus: 'idle',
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

vi.mock('../components/AgentPlanningUpdates', () => ({
  AgentPlanningUpdates: () => null,
}));

vi.mock('../components/AgentProcessAttentionUpdates', () => ({
  AgentProcessAttentionUpdates: () => null,
}));

// Heavy tab contents only: the shell itself, its close button, tabs, and the
// panels context stay real.
vi.mock('../components/AgentWorkspacePanel', () => ({
  AgentWorkspacePanel: () => <div data-testid="mock-workspace-panel" />,
}));

vi.mock('../components/AgentProcessPanel', () => ({
  AgentProcessPanel: () => <div data-testid="mock-process-panel" />,
}));

vi.mock('../components/AgentPlanningPanel', () => ({
  AgentPlanningPanel: () => <div data-testid="mock-planning-panel" />,
}));

vi.mock('@/lib/analytics', async (importOriginal) => {
  const actual = await importOriginal<typeof import('@/lib/analytics')>();
  return {
    ...actual,
    trackPanelAction: vi.fn(),
    trackShortcutUsed: vi.fn(),
  };
});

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

describe('AgentChatView mobile sheet close (real path)', () => {
  beforeEach(() => {
    mocks.agentSessionState = createSessionState({
      session: createMockSession(),
    });
    mocks.isMobile = true;
    mocks.searchParams = new URLSearchParams();
    mocks.setSearchParams = vi.fn();
    mocks.injectMessages = vi.fn().mockResolvedValue(undefined);
    mocks.appendToolMessages = vi.fn().mockResolvedValue(undefined);
    mocks.submit = vi.fn().mockResolvedValue(undefined);
    vi.mocked(agentCallBuiltinTool).mockReset();
  });

  it('closes the mobile sheet through the real shell close button and panels provider', async () => {
    render(<AgentChatView />);

    // The shell starts closed: neither the sheet dialog nor the shell region
    // is in the document.
    expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    expect(
      screen.queryByRole('region', { name: 'Agent panels' }),
    ).not.toBeInTheDocument();

    // Open the shell through the real keyboard shortcut: Ctrl+Shift+U maps to
    // openPanel('workspace') in usePanelShortcuts, which opens the real
    // AgentPanelsProvider shell.
    fireEvent.keyDown(document, { key: 'u', ctrlKey: true, shiftKey: true });

    // The real Sheet renders the real shell inside the dialog.
    await waitFor(() => {
      expect(screen.getByRole('dialog')).toBeInTheDocument();
    });
    expect(
      screen.getByRole('region', { name: 'Agent panels' }),
    ).toBeInTheDocument();
    expect(screen.getByTestId('mock-workspace-panel')).toBeInTheDocument();

    // Click the real AgentSidePanelShell close button.
    fireEvent.click(
      screen.getByRole('button', { name: 'Close agent panels' }),
    );

    // The real closeShell must flip the sheet's open state to false and the
    // real Sheet must unmount its content (dialog and shell region gone).
    await waitFor(() => {
      expect(screen.queryByRole('dialog')).not.toBeInTheDocument();
    });
    expect(
      screen.queryByRole('region', { name: 'Agent panels' }),
    ).not.toBeInTheDocument();
  });

  it('keeps a composer gutter below the open mobile sheet (#3575)', async () => {
    render(<AgentChatView />);
    fireEvent.keyDown(document, { key: 'u', ctrlKey: true, shiftKey: true });
    const dialog = await waitFor(() => {
      const el = screen.getByRole('dialog');
      expect(el).toBeInTheDocument();
      return el;
    });
    // The sheet stops above the composer so the composer stays visible and
    // tappable while a panel is open (no close→type→reopen cycle).
    expect(dialog).toHaveClass(
      ...MOBILE_SHEET_COMPOSER_GUTTER_CLASS.split(' '),
    );
  });
});