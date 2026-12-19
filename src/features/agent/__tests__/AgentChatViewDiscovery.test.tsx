/**
 * AgentChatView MCP discovery toasts (#3682 split of the 889-line
 * `AgentChatView.test.tsx`): loading, partial warning, and success toasts
 * during proxy initialization. Shared mocks and builders live in
 * `./agentChatViewTestKit` (gatekeeper G1.1 on #3709); test bodies are
 * unchanged.
 */
import { render, screen } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import { createToolMessagePair } from '@/lib/chat-utils';
import AgentChatView from '../AgentChatView';

import {
  mocks,
  createBaseRuntimeState,
  createSessionState,
  createMockSession,
 } from './agentChatViewTestKit';

vi.mock('react-router-dom', async () => (await import('./agentChatViewTestKit')).reactRouterDomMock());
vi.mock('@/context/AgentSessionContext', async () => (await import('./agentChatViewTestKit')).agentSessionContextMock());
vi.mock('@/context/AgentChatContext', async () => (await import('./agentChatViewTestKit')).agentChatContextMock());
vi.mock('@/context/AgentPanelsContext', async () => (await import('./agentChatViewTestKit')).agentPanelsContextMock());
vi.mock('@/hooks/use-mobile', async () => (await import('./agentChatViewTestKit')).useMobileMock());
vi.mock('@/hooks/use-settings', async () => (await import('./agentChatViewTestKit')).useSettingsMock());
vi.mock('../hooks/useAgentResourceAttachment', async () => (await import('./agentChatViewTestKit')).useAgentResourceAttachmentMock());
vi.mock('@/context/AgentFilePreviewContext', async () => (await import('./agentChatViewTestKit')).agentFilePreviewContextMock());
vi.mock('../components/AgentFilePreviewHost', async () => (await import('./agentChatViewTestKit')).agentFilePreviewHostMock());
vi.mock('../components/AgentChatHeader', async () => (await import('./agentChatViewTestKit')).agentChatHeaderMock());
vi.mock('../components/AgentChatStatusBar', async () => (await import('./agentChatViewTestKit')).agentChatStatusBarMock());
vi.mock('../components/AgentChatMessages', async () => (await import('./agentChatViewTestKit')).agentChatMessagesMock());
vi.mock('../components/AgentChatInput', async () => (await import('./agentChatViewTestKit')).agentChatInputMock());
vi.mock('../components/AgentChatAttachedFiles', async () => (await import('./agentChatViewTestKit')).agentChatAttachedFilesMock());
vi.mock('../components/ComposerBusyTipStrip', async () => (await import('./agentChatViewTestKit')).composerBusyTipStripMock());
vi.mock('../components/AgentSidePanelShell', async () => (await import('./agentChatViewTestKit')).agentSidePanelShellMock());
vi.mock('../components/AgentPlanningUpdates', async () => (await import('./agentChatViewTestKit')).agentPlanningUpdatesMock());
vi.mock('../components/AgentProcessAttentionUpdates', async () => (await import('./agentChatViewTestKit')).agentProcessAttentionUpdatesMock());
vi.mock('@/components/ui/sheet', async () => (await import('./agentChatViewTestKit')).sheetMock());
vi.mock('@/components/ui/LoadingSpinner', async () => (await import('./agentChatViewTestKit')).loadingSpinnerMock());
vi.mock('@/lib/backend/agent-commands', async () => (await import('./agentChatViewTestKit')).agentCommandsMock());
vi.mock(
  '@/lib/chat-utils',
  async (importOriginal) =>
    (await import('./agentChatViewTestKit')).chatUtilsMock(importOriginal),
);
vi.mock('@paralleldrive/cuid2', async () => (await import('./agentChatViewTestKit')).cuid2Mock());
vi.mock('../components/UserPromptDialog', async () => (await import('./agentChatViewTestKit')).userPromptDialogMock());
vi.mock('sonner', async () => (await import('./agentChatViewTestKit')).sonnerMock());
vi.mock('@/lib/logger', async () => (await import('./agentChatViewTestKit')).loggerMock());

describe('AgentChatView MCP discovery', () => {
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
});
