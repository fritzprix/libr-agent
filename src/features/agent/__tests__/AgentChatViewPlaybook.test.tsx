/**
 * AgentChatView playbook kickoff (#3682 split of the 889-line
 * `AgentChatView.test.tsx`): selectPlaybook-then-submit and the
 * already-busy path. Shared mocks and builders live in
 * `./agentChatViewTestKit` (gatekeeper G1.1 on #3709); test bodies are
 * unchanged.
 */
import { render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import { createToolMessagePair } from '@/lib/chat-utils';
import AgentChatView from '../AgentChatView';
import { playbookStartToastId } from '../playbookStartFeedback';

import {
  mocks,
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
