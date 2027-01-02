import { useEffect, useRef } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';

import { retryFailedMcpServers } from '@/context/agent-session/mcpServerFailureFeedback';
import type {
  SessionRuntimeInitResult,
  SessionRuntimePhase,
  SessionRuntimeServerState,
} from '@/models/agent-ipc';

const SUCCESS_TOAST_MS = 2500;
const FAILURE_TOAST_MS = 8000;

interface UseMcpDiscoveryToastsArgs {
  hasSession: boolean;
  isProxyReady: boolean;
  phase: SessionRuntimePhase;
  initResult: SessionRuntimeInitResult;
  servers: readonly SessionRuntimeServerState[];
  sessionId?: string;
  currentStep?: string | null;
}

function discoveryToastId(sessionId: string): string {
  return `mcp-discovery:${sessionId}`;
}

/**
 * Surfaces external MCP discovery via Sonner instead of a chat-top banner.
 * Session hydration and builtin-only startups stay silent; the chat overlay
 * and keep-alive host already cover that wait. This hook is the only owner of
 * MCP result toasts: one merged warning names how many tool servers did not
 * start and offers one Retry action for all of them; the raw error text lives
 * in the status-bar Retry tooltip instead.
 */
export function useMcpDiscoveryToasts({
  hasSession,
  isProxyReady,
  phase,
  initResult,
  servers,
  sessionId,
  currentStep,
}: UseMcpDiscoveryToastsArgs): void {
  const { t } = useTranslation();
  const resultKeyBySessionRef = useRef<Map<string, string>>(new Map());

  const hasServers = servers.length > 0;
  const showLoading =
    hasSession && !isProxyReady && phase === 'initializing' && hasServers;
  const discoveryFinished =
    isProxyReady || phase === 'failed' || initResult !== 'pending';
  const isTerminalPhase =
    phase === 'ready' || phase === 'degraded' || phase === 'failed';

  useEffect(() => {
    if (!sessionId || !hasSession) {
      return;
    }

    const id = discoveryToastId(sessionId);

    if (!showLoading) {
      // Session hydration and builtin-only startups stay silent. Dismiss so a
      // previous MCP loading toast cannot linger after a fast switch.
      toast.dismiss(id);
      return;
    }

    toast.loading(currentStep || t('agent.statusBar.loadingTools'), {
      id,
    });
  }, [sessionId, hasSession, showLoading, currentStep, t]);

  useEffect(() => {
    if (!sessionId || !hasSession || showLoading) {
      return;
    }
    if (!discoveryFinished || !isTerminalPhase) {
      return;
    }

    // Only a real failure (status `failed`) counts; `timed_out` means the
    // server is still starting in the background, not failed.
    const failedServers = servers.filter(
      (server) => server.status === 'failed',
    );
    const failedNames = failedServers.map((server) => server.name).sort();

    // The key includes the failed names so a server that fails after an
    // earlier toast still shows a new one.
    const resultKey = `${initResult}:${phase}:${failedNames.join('|')}`;
    if (resultKeyBySessionRef.current.get(sessionId) === resultKey) {
      return;
    }

    const id = discoveryToastId(sessionId);

    if (initResult === 'success') {
      if (!hasServers) {
        return;
      }
      toast.success(t('agent.statusBar.mcpResultSuccess'), {
        id,
        duration: SUCCESS_TOAST_MS,
      });
      resultKeyBySessionRef.current.set(sessionId, resultKey);
      return;
    }

    if (failedServers.length > 0) {
      toast.warning(
        t('agent.statusBar.mcpServersFailed', { count: failedServers.length }),
        {
          id,
          duration: FAILURE_TOAST_MS,
          action: {
            label: t('common.retry', 'Retry'),
            onClick: () => {
              // Drop the recorded key so a retry that fails again toasts again.
              resultKeyBySessionRef.current.delete(sessionId);
              void retryFailedMcpServers(sessionId, failedNames);
            },
          },
        },
      );
      resultKeyBySessionRef.current.set(sessionId, resultKey);
      return;
    }

    if (initResult === 'failed' || phase === 'failed') {
      // Failed initialization without failed server rows (for example no
      // server rows at all): no count fits, so show the generic failure text
      // with no Retry action and no raw error detail.
      toast.warning(t('agent.statusBar.mcpResultFailed'), {
        id,
        duration: FAILURE_TOAST_MS,
      });
      resultKeyBySessionRef.current.set(sessionId, resultKey);
    }
  }, [
    sessionId,
    hasSession,
    showLoading,
    discoveryFinished,
    isTerminalPhase,
    hasServers,
    initResult,
    phase,
    servers,
    t,
  ]);

  useEffect(() => {
    if (!sessionId) {
      return;
    }
    const id = discoveryToastId(sessionId);
    return () => {
      toast.dismiss(id);
    };
  }, [sessionId]);
}
