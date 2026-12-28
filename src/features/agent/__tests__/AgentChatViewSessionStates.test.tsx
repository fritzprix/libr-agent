/**
 * AgentChatView session loading and failure states (#3682 split of the
 * 889-line `AgentChatView.test.tsx`): the blocking loader, the lazy-dialog
 * preload (#3587 B-15), start-failure retry/back (#3561), keep-mounted
 * hydration, and the two empty-states (#3563). Shared mocks and builders live in
 * `./agentChatViewTestKit` (gatekeeper G1.1 on #3709); test bodies are
 * unchanged.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import '@testing-library/jest-dom/vitest';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import { createToolMessagePair } from '@/lib/chat-utils';
import AgentChatView from '../AgentChatView';

import {
  mocks,
  dialogChunk,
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

describe('AgentChatView session states', () => {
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

  // #3829: a warm session's creation burst can emit Initializing/Ready
  // events faster than openAgentSession returns, so the runtime phase is
  // already settled while the open is still pending. The blocking loader
  // must stay mounted for the whole pending-open window — the
  // hydration-overlay snapshot screen timed out on windows-latest/macos-15
  // when the phase flip unmounted it between mount and settle.
  it('keeps the blocking loader while the open is in flight after the runtime phase settled', () => {
    mocks.agentSessionState = createSessionState({
      isSessionLoading: false,
      isSessionOpening: true,
      runtimeState: {
        ...createBaseRuntimeState(),
        phase: 'ready',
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
