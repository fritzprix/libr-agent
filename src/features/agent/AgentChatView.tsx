import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useRef,
  useState,
  type ReactNode,
  type CSSProperties,
} from 'react';
import { useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { agentCallBuiltinTool } from '@/lib/backend/agent-commands';
import { safeInvoke } from '@/lib/backend/core';
import { MCPContent } from '@/lib/mcp';
import { toast } from 'sonner';
import { useAgentChatActions } from '@/context/AgentChatContext';
import {
  AgentSessionProvider,
  useAgentSessionState,
  useOptionalAgentSessionState,
} from '@/context/AgentSessionContext';
import { AgentChatProvider } from '@/context/AgentChatContext';
import { AgentFilePreviewProvider } from '@/context/AgentFilePreviewContext';
import {
  AgentPanelsProvider,
  useAgentPanels,
} from '@/context/AgentPanelsContext';
import { AgentFilePreviewHost } from './components/AgentFilePreviewHost';
import { AgentChatHeader } from './components/AgentChatHeader';
import { AgentChatStatusBar } from './components/AgentChatStatusBar';
import { AgentChatMessages } from './components/AgentChatMessages';
import { AgentChatInput } from './components/AgentChatInput';
import { AgentChatAttachedFiles } from './components/AgentChatAttachedFiles';
import { ComposerBusyTipStrip } from './components/ComposerBusyTipStrip';
import { AgentSidePanelShell } from './components/AgentSidePanelShell';
import { AgentPlanningUpdates } from './components/AgentPlanningUpdates';
import { AgentProcessAttentionUpdates } from './components/AgentProcessAttentionUpdates';
import { SessionLoadingOverlay } from './components/SessionLoadingOverlay';
import { PanelResizeHandle } from './components/PanelResizeHandle';
import { usePanelShortcuts } from './hooks/usePanelShortcuts';
import { MIN_PANEL_WIDTH, usePanelWidth } from './hooks/usePanelWidth';
import { getLogger } from '@/lib/logger';
import { AgentResourceAttachmentProvider } from './hooks/useAgentResourceAttachment';
import { useMcpDiscoveryToasts } from './hooks/useMcpDiscoveryToasts';
import { useTranslation } from 'react-i18next';
import { useIsMobile, useIsPortrait } from '@/hooks/use-mobile';
import { useSettings } from '@/hooks/use-settings';
import {
  DOCUMENT_CONTENT_RAIL_CLASS,
  isDocumentMessageLayout,
} from '@/features/agent/lib/message-layout';
import { cn } from '@/lib/utils';
import LoadingSpinner from '@/components/ui/LoadingSpinner';
import { Button } from '@/components/ui/button';
import { ArrowLeft, MonitorX, RotateCcw } from 'lucide-react';
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from '@/components/ui/sheet';
import { playbookStartToastId } from './playbookStartFeedback';
import { recordUiToolInvocation } from './lib/recordUiToolInvocation';

const logger = getLogger('AgentChatView');

const UserPromptDialog = lazy(() => import('./components/UserPromptDialog'));

const AGENT_CHAT_COMPOSER_OVERLAP_STYLE = {
  '--agent-chat-composer-overlap': '64px',
} as CSSProperties;

function getSessionLoadingLabel(
  isStartingSession: boolean,
  isDockerProvisioning: boolean,
  dockerImage: string | undefined,
  t: (key: string, options?: Record<string, unknown>) => string,
): string {
  if (isDockerProvisioning) {
    return t('agent.chat.preparingDocker', {
      image: dockerImage ?? 'Docker image',
    });
  }
  return isStartingSession
    ? t('agent.start.startingSession')
    : t('agent.chat.loadingSession');
}

interface DesktopPanelRailProps {
  open: boolean;
  width: number;
  children: ReactNode;
}

function DesktopPanelRail({ open, width, children }: DesktopPanelRailProps) {
  const railRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    const rail = railRef.current;
    if (!rail) {
      return;
    }

    if (!open) {
      rail.setAttribute('inert', '');
      return;
    }

    rail.removeAttribute('inert');
  }, [open]);

  return (
    <aside
      ref={railRef}
      aria-hidden={!open}
      data-open={open}
      data-testid="desktop-panel-rail"
      data-panel-width={width}
      // Push layout: the rail is a flex sibling taking real width, so the chat
      // column narrows with it. Width changes reflow once per open/close —
      // never per frame (Virtuoso jitter).
      // `relative` makes the rail the nearest positioned ancestor so
      // PanelResizeHandle anchors at the rail's left edge (the chat/rail
      // boundary) instead of the chat-body container (#3556).
      style={{ width: open ? width : 0 }}
      className={cn(
        'relative shrink-0 overflow-hidden',
        !open && 'pointer-events-none',
      )}
    >
      {children}
    </aside>
  );
}

interface MobilePanelSheetProps {
  description: string;
  open: boolean;
  side: 'left' | 'right';
  title: string;
  onOpenChange: (open: boolean) => void;
  children: ReactNode;
}

// #3575: in overlay mode the sheet must leave a composer gutter at the bottom
// of the viewport, so the composer stays visible and tappable while a panel
// is open (close→type→reopen cycles are the defect). The sheet anchors from
// the top and stops above the empty-composer height; a grown composer grows
// upward into the sheet region but its lower part stays visible and tappable.
export const MOBILE_SHEET_COMPOSER_GUTTER_CLASS = 'bottom-[7.5rem] h-auto';

function MobilePanelSheet({
  children,
  description,
  open,
  side,
  title,
  onOpenChange,
}: MobilePanelSheetProps) {
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      {/* The shell header provides the close button; hide SheetContent's built-in one. */}
      <SheetContent
        side={side}
        className={cn(
          'w-full max-w-none gap-0 p-0 sm:max-w-sm [&>button]:hidden',
          MOBILE_SHEET_COMPOSER_GUTTER_CLASS,
        )}
      >
        <SheetHeader className="sr-only">
          <SheetTitle>{title}</SheetTitle>
          <SheetDescription>{description}</SheetDescription>
        </SheetHeader>
        <div className="h-full">{children}</div>
      </SheetContent>
    </Sheet>
  );
}

function AgentChatComposer() {
  const {
    value: { display },
  } = useSettings();
  const isDocumentMode = isDocumentMessageLayout(display?.messageLayout);

  return (
    // Standard gutter: in push mode the rail narrows the whole chat column;
    // in overlay mode the sheet covers the composer instead.
    <div className="relative shrink-0 pl-4 pr-4 pb-4">
      <div
        aria-hidden="true"
        style={{ height: 'var(--agent-chat-composer-overlap, 64px)' }}
      />
      <div
        className="relative z-10"
        style={{
          marginTop: 'calc(var(--agent-chat-composer-overlap, 64px) * -1)',
        }}
      >
        <div className="pointer-events-none absolute inset-x-0 -top-12 h-32 bg-gradient-to-t from-background/80 via-background/28 to-transparent" />
        <div
          className={cn(isDocumentMode ? DOCUMENT_CONTENT_RAIL_CLASS : null)}
        >
          <AgentChatAttachedFiles />
          <ComposerBusyTipStrip />
          <AgentChatInput />
        </div>
      </div>
    </div>
  );
}

/**
 * Agent Chat View - Compound Component Pattern
 *
 * Enhanced UI for agent chat interaction with three-column layout.
 *
 * Layout:
 * - Left: Workspace or Processes panel (mutually exclusive)
 * - Center: Chat interface
 * - Right: Planning panel (optional)
 *
 * Features:
 * - Virtualized message rendering with react-virtuoso
 * - Tool call visualization with AgentToolCallGroup
 * - Side panel management via AgentPanelsContext
 * - Workflow status display
 */

function AgentChatInner() {
  const isMobile = useIsMobile();
  const isPortrait = useIsPortrait();
  // Overlay (sheet) whenever side-by-side push does not fit: narrow, or
  // portrait but still narrow (#3584 gates portrait on width).
  const overlayPanels = isMobile || isPortrait;
  const { closeShell, openShell, isShellOpen } = useAgentPanels();
  const showSidePanel = isShellOpen();
  const { t } = useTranslation();
  usePanelShortcuts();
  const {
    containerRef,
    panelWidth,
    maxWidth,
    setPanelWidth,
    commitPanelWidth,
    resetPanelWidth,
  } = usePanelWidth();

  const [searchParams, setSearchParams] = useSearchParams();
  const { pendingUserPrompt, session } = useAgentSessionState();
  // #3587 B-15: warm the lazy UserPromptDialog chunk as soon as a prompt is
  // pending, so the first open cannot render a frame with no dialog while
  // the Suspense fallback (null) waits for the chunk.
  useEffect(() => {
    if (pendingUserPrompt) {
      void import('./components/UserPromptDialog');
    }
  }, [pendingUserPrompt]);
  const { appendToolMessages, submit } = useAgentChatActions();
  const hasExecutedPlaybookRef = useRef(false);
  const hasOpenedShellRef = useRef(!overlayPanels && showSidePanel);
  const [playbookLaunchPhase, setPlaybookLaunchPhase] = useState<
    'starting' | null
  >(null);

  useEffect(() => {
    if (!overlayPanels && showSidePanel) {
      hasOpenedShellRef.current = true;
    }
  }, [overlayPanels, showSidePanel]);

  const hasOpenedShellDesktop =
    !overlayPanels && (showSidePanel || hasOpenedShellRef.current);

  const playbookId = searchParams.get('playbookId');
  const sessionId = session?.id;
  const assistantId = session?.assistant?.id;

  const executePlaybookSelection = useCallback(
    async (selectedPlaybookId: string, toastId: string) => {
      if (!sessionId) return;
      logger.info('Auto-executing playbook', {
        playbookId: selectedPlaybookId,
      });

      try {
        const result = await agentCallBuiltinTool<{ content: MCPContent[] }>(
          sessionId,
          'playbook__selectPlaybook',
          { id: selectedPlaybookId },
        );

        await recordUiToolInvocation(
          { appendToolMessages, submit },
          {
            toolName: 'playbook__selectPlaybook',
            params: { id: selectedPlaybookId },
            result: result.content ?? [],
            sessionId,
            assistantId,
            kickoffUserText: t('agent.chat.playbookContinuePrompt'),
          },
        );

        toast.success(t('agent.chat.playbookStartedAutomatically'), {
          id: toastId,
        });
      } catch (error) {
        logger.error('Failed to auto-select playbook', error);
        toast.error(t('agent.chat.failedToStartPlaybookWorkflow'), {
          id: toastId,
        });
      }
    },
    [appendToolMessages, assistantId, sessionId, submit, t],
  );

  useEffect(() => {
    if (!sessionId || !playbookId || hasExecutedPlaybookRef.current) {
      return;
    }

    const toastId = playbookStartToastId(playbookId);
    hasExecutedPlaybookRef.current = true;
    setPlaybookLaunchPhase('starting');
    toast.loading(t('agent.chat.startingPlaybookWorkflow'), { id: toastId });

    // Record selectPlaybook in history, then submit() kicks LLM (queues if busy).
    void executePlaybookSelection(playbookId, toastId).finally(() => {
      setPlaybookLaunchPhase(null);
    });

    // Remove query param to prevent re-execution on refresh or render.
    setSearchParams(
      (prev) => {
        const nextParams = new URLSearchParams(prev);
        nextParams.delete('playbookId');
        return nextParams;
      },
      { replace: true },
    );
  }, [executePlaybookSelection, playbookId, sessionId, setSearchParams, t]);

  const playbookLaunchLabel =
    playbookLaunchPhase === 'starting'
      ? t('agent.chat.startingPlaybookWorkflow')
      : null;

  const handleSidePanelSheetOpenChange = useCallback(
    (nextOpen: boolean) => {
      if (nextOpen) {
        openShell();
        return;
      }
      closeShell();
    },
    [closeShell, openShell],
  );

  return (
    <>
      {sessionId && pendingUserPrompt ? (
        <Suspense fallback={null}>
          <UserPromptDialog
            sessionId={sessionId}
            promptState={pendingUserPrompt}
          />
        </Suspense>
      ) : null}
      <div
        className="flex h-full w-full flex-col overflow-hidden rounded-2xl border border-border/50 bg-background font-sans shadow-chat-surface"
        style={AGENT_CHAT_COMPOSER_OVERLAP_STYLE}
      >
        <AgentChatHeader />
        <div
          ref={containerRef}
          className="group/chat-body relative flex min-h-0 flex-1 overflow-hidden"
          data-testid="agent-chat-body"
        >
          {/* Push layout: the chat column flexes against the panel rail. */}
          <div className="flex min-h-0 min-w-0 flex-1 flex-col">
            <AgentChatStatusBar />
            {playbookLaunchLabel ? (
              <div
                className="flex items-center gap-2 border-b border-border/60 bg-muted/40 px-4 py-2 text-sm text-muted-foreground"
                data-testid="playbook-launch-pending"
                role="status"
                aria-live="polite"
              >
                <LoadingSpinner size="sm" className="border-2 shrink-0" />
                <span>{playbookLaunchLabel}</span>
              </div>
            ) : null}
            <AgentChatMessages />
            {/* Composer stays inside the chat column so the rail spans to the bottom. */}
            <AgentChatComposer />
          </div>

          {!overlayPanels && hasOpenedShellDesktop ? (
            <DesktopPanelRail open={showSidePanel} width={panelWidth}>
              <PanelResizeHandle
                panelWidth={panelWidth}
                minWidth={MIN_PANEL_WIDTH}
                maxWidth={maxWidth}
                disabled={!showSidePanel}
                onResize={setPanelWidth}
                onResizeEnd={commitPanelWidth}
                onReset={resetPanelWidth}
              />
              <AgentSidePanelShell isVisible={showSidePanel} variant="rail" />
            </DesktopPanelRail>
          ) : null}
        </div>
      </div>

      {overlayPanels ? (
        <MobilePanelSheet
          open={showSidePanel}
          onOpenChange={handleSidePanelSheetOpenChange}
          side="right"
          title={t('agent.panels.shellTitle', 'Agent panels')}
          description={t('agent.panels.shellTitle', 'Agent panels')}
        >
          <AgentSidePanelShell isVisible variant="sheet" />
        </MobilePanelSheet>
      ) : null}
      <AgentPlanningUpdates />
      <AgentProcessAttentionUpdates />
    </>
  );
}

/** #3563: centered empty-state for the two dead-end failure views (session
 * not found, session context unavailable). Replaces the bare red-text line
 * with an icon, the one-line cause, and visible escape actions. Retry
 * re-runs the whole view: a fresh mount re-runs openAgentSession, the same
 * reload primitive ErrorBoundary uses for a stuck view. */
function SessionFailureEmptyState({
  cause,
  onRetry,
}: {
  cause: string;
  onRetry: () => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();

  return (
    <div className="flex h-full items-center justify-center p-4">
      <div
        className="flex max-w-sm flex-col items-center gap-3 text-center"
        role="alert"
        data-testid="session-failure-empty-state"
      >
        <MonitorX className="size-8 text-muted-foreground" aria-hidden="true" />
        <p className="text-sm text-muted-foreground">{cause}</p>
        <div className="flex items-center gap-2">
          <Button
            type="button"
            size="sm"
            variant="outline"
            onClick={() => navigate('/agent')}
            className="gap-1.5"
          >
            <ArrowLeft className="size-3.5" />
            {t('agent.chat.backToSessions')}
          </Button>
          <Button type="button" size="sm" onClick={onRetry} className="gap-1.5">
            <RotateCcw className="size-3.5" />
            {t('common.retry')}
          </Button>
        </div>
      </div>
    </div>
  );
}

function AgentChatViewContent({
  optionalSessionState,
  routeSessionId,
}: {
  optionalSessionState: NonNullable<
    ReturnType<typeof useOptionalAgentSessionState>
  >;
  routeSessionId?: string;
}) {
  const { t } = useTranslation();
  const { session, isSessionLoading, isSessionOpening } = optionalSessionState;
  const runtimeState = optionalSessionState.runtimeState;
  const attachmentSessionId = session?.id ?? routeSessionId ?? '';
  const isStartingSession =
    session?.status === 'idle' && session?.id === routeSessionId;
  const isDockerProvisioning =
    session?.status === 'provisioning' ||
    runtimeState.initialization.docker !== undefined;
  const sessionLoadingLabel = getSessionLoadingLabel(
    isStartingSession,
    isDockerProvisioning,
    session?.dockerConfig?.image ??
      (session?.dockerConfig?.attachContainer
        ? `attach:${session.dockerConfig.attachContainer}`
        : undefined) ??
      runtimeState.initialization.docker?.image,
    t,
  );
  const initializationStep =
    runtimeState.initialization.docker?.step ??
    runtimeState.initialization.currentStep ??
    optionalSessionState.initializationStep?.step;
  const runtimeError =
    runtimeState.phase === 'failed'
      ? (runtimeState.initialization.docker?.error ??
        runtimeState.initialization.error)
      : undefined;
  const initializationError =
    runtimeError ??
    (session?.status === 'error' ? session.statusReason : undefined) ??
    null;
  const isProxyReady = optionalSessionState.isProxyReady;
  // #3829: the blocking loader covers the whole pending-open window.
  // `isSessionOpening` keeps it mounted while the open invoke is in flight
  // even when backend runtime events already settled the phase — a warm
  // session's creation burst otherwise flips the phase between mount and
  // open-resolve and unmounts the loader mid-window (#3825 hydration
  // contract: the loader shows while openAgentSession is still pending).
  const shouldShowBlockingLoader =
    (!session || runtimeState.phase === 'failed') &&
    (isSessionLoading || isSessionOpening);
  useMcpDiscoveryToasts({
    hasSession: Boolean(session),
    isProxyReady,
    phase: runtimeState.phase,
    initResult: runtimeState.initialization.result,
    servers: runtimeState.servers,
    sessionId: session?.id,
    currentStep: initializationStep,
  });

  // #3561: recovery actions for the blocking loader's failed state — the
  // failed state was a dead end (no session-level retry or back, and no
  // alert semantics). Retry re-opens the session through the same
  // agent_resume_session primitive the backend exposes for reopening.
  // The blocking loader also shows when `!session` (the row has not loaded
  // yet), so the id falls back to the route param — otherwise Retry vanishes
  // exactly when the session failed to come up.
  const retrySessionId = session?.id ?? routeSessionId;
  const navigate = useNavigate();
  const handleRetrySessionStart = useCallback(async () => {
    if (!retrySessionId) return;
    try {
      await safeInvoke('agent_resume_session', { sessionId: retrySessionId });
    } catch (error) {
      logger.error('Failed to retry session start', error);
      toast.error(t('agent.chat.retrySessionStartFailed'));
    }
  }, [retrySessionId, t]);

  const handleBackToSessions = useCallback(() => {
    navigate('/agent');
  }, [navigate]);

  return (
    <AgentResourceAttachmentProvider sessionId={attachmentSessionId}>
      {shouldShowBlockingLoader ? (
        <SessionLoadingOverlay
          label={sessionLoadingLabel}
          sessionId={retrySessionId}
          initializationStep={initializationStep}
          initializationError={initializationError}
          servers={runtimeState.servers}
          initResult={runtimeState.initialization.result}
          variant="blocking"
          onRetry={handleRetrySessionStart}
          onBack={handleBackToSessions}
        />
      ) : !session ? (
        <SessionFailureEmptyState
          cause={t('agent.chat.sessionNotFoundOrFailed')}
          onRetry={() => window.location.reload()}
        />
      ) : (
        <div className="relative h-full">
          <AgentChatProvider>
            <AgentPanelsProvider>
              <AgentFilePreviewProvider>
                <AgentChatInner />
                <AgentFilePreviewHost />
              </AgentFilePreviewProvider>
            </AgentPanelsProvider>
          </AgentChatProvider>
        </div>
      )}
    </AgentResourceAttachmentProvider>
  );
}

export default function AgentChatView() {
  const { t } = useTranslation();
  const { sessionId: routeSessionId } = useParams<{ sessionId?: string }>();
  const optionalSessionState = useOptionalAgentSessionState();
  const shouldProvideSession =
    optionalSessionState === undefined && !!routeSessionId;

  if (shouldProvideSession) {
    return (
      <AgentSessionProvider sessionId={routeSessionId}>
        <AgentChatView />
      </AgentSessionProvider>
    );
  }

  if (!optionalSessionState) {
    return (
      <SessionFailureEmptyState
        cause={t('agent.chat.sessionContextUnavailable')}
        onRetry={() => window.location.reload()}
      />
    );
  }

  return (
    <AgentChatViewContent
      optionalSessionState={optionalSessionState}
      routeSessionId={routeSessionId}
    />
  );
}
