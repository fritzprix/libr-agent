/**
 * AgentChatView side-panel layout (#3682 split of the 889-line
 * `AgentChatView.test.tsx`): desktop rail, composer gutter, resize handle
 * (#3556), and portrait/mobile sheet behaviour. Shared mocks and builders live in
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

describe('AgentChatView side-panel layout', () => {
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
});
