import { useState } from 'react';
import { AlertCircle, ArrowLeft, Check, RotateCcw } from 'lucide-react';
import { useTranslation } from 'react-i18next';

import LoadingSpinner from '@/components/ui/LoadingSpinner';
import { Button } from '@/components/ui';
import { isMcpServerTimeoutError } from '@/context/agent-session/mcpServerFailureFeedback';
import { safeInvoke } from '@/lib/backend/core';
import type {
  SessionRuntimeInitResult,
  SessionRuntimeServerState,
} from '@/models/agent-ipc';
import { cn } from '@/lib/utils';

interface SessionLoadingOverlayProps {
  label: string;
  sessionId?: string;
  initializationStep?: string | null;
  initializationError?: string | null;
  variant: 'blocking' | 'overlay';
  servers?: SessionRuntimeServerState[];
  initResult?: SessionRuntimeInitResult;
  /** #3561: failed-state recovery actions. Without them the failed state
   * stays a dead end; the actions row only renders for the failed state. */
  onRetry?: () => void;
  onBack?: () => void;
}

function serverStatusLabel(
  server: SessionRuntimeServerState,
  t: (key: string, options?: Record<string, string | number>) => string,
): string {
  switch (server.status) {
    case 'ready':
      return t('agent.statusBar.mcpServerReadyTools', {
        count: server.toolCount,
      });
    case 'connecting':
      return t('agent.statusBar.mcpServerConnecting');
    case 'discovering_tools':
      return t('agent.statusBar.mcpServerDiscovering');
    case 'timed_out':
      // The session stopped waiting; the server keeps starting in the background.
      return t('agent.statusBar.mcpServerStarting');
    case 'failed': {
      const error = server.error?.trim() ?? '';
      if (error && isMcpServerTimeoutError(error)) {
        return t('agent.statusBar.mcpServerTimedOut');
      }
      return t('agent.statusBar.mcpServerFailedShort');
    }
    default:
      return server.transport;
  }
}

function ServerStatusIcon({ server }: { server: SessionRuntimeServerState }) {
  if (server.status === 'ready') {
    return (
      <Check className="size-3.5 shrink-0 text-emerald-600 dark:text-emerald-400" />
    );
  }
  if (server.status === 'failed') {
    return <AlertCircle className="size-3.5 shrink-0 text-destructive" />;
  }
  return (
    <LoadingSpinner
      size="sm"
      className="border-2 text-amber-600 dark:text-amber-400 shrink-0"
    />
  );
}

function McpServerStatusList({
  servers,
  sessionId,
}: {
  servers: SessionRuntimeServerState[];
  sessionId?: string;
}) {
  const { t } = useTranslation();
  const [retryingServers, setRetryingServers] = useState<
    Record<string, boolean>
  >({});

  const handleRetry = async (serverName: string) => {
    if (!sessionId) return;
    setRetryingServers((prev) => ({ ...prev, [serverName]: true }));
    try {
      await safeInvoke('retry_session_mcp_server', { sessionId, serverName });
    } catch {
      // safeInvoke returns null on error and logs; the background discovery will transition state
    } finally {
      setRetryingServers((prev) => ({ ...prev, [serverName]: false }));
    }
  };

  if (servers.length === 0) {
    return null;
  }

  return (
    <ul
      className="flex flex-col gap-1 mt-2 w-full max-w-sm"
      data-testid="mcp-server-status-list"
    >
      {servers.map((server) => {
        const isRetrying = Boolean(retryingServers[server.name]);
        return (
          <li
            key={`${server.transport}:${server.name}`}
            className={cn(
              'flex items-center gap-2 text-xs',
              server.status === 'failed'
                ? 'text-destructive/90'
                : server.status === 'ready'
                  ? 'text-emerald-700 dark:text-emerald-300'
                  : 'text-muted-foreground',
            )}
          >
            <ServerStatusIcon server={server} />
            <span className="font-medium truncate">{server.name}</span>
            <span className="opacity-90 shrink-0">{server.transport}</span>
            <span className="opacity-90 truncate">
              {serverStatusLabel(server, t)}
            </span>
            {server.status === 'failed' && sessionId ? (
              <button
                type="button"
                onClick={() => void handleRetry(server.name)}
                disabled={isRetrying}
                className="ml-auto inline-flex items-center gap-1 px-1.5 py-0.5 text-[11px] rounded border border-border bg-background hover:bg-accent text-foreground disabled:opacity-50"
                title={t('common.retry', 'Retry')}
              >
                <RotateCcw
                  className={cn('size-3', isRetrying && 'animate-spin')}
                />
                <span>{t('common.retry', 'Retry')}</span>
              </button>
            ) : null}
          </li>
        );
      })}
    </ul>
  );
}

export function SessionLoadingOverlay({
  label,
  sessionId,
  initializationStep,
  initializationError,
  variant,
  servers = [],
  initResult,
  onRetry,
  onBack,
}: SessionLoadingOverlayProps) {
  const { t } = useTranslation();
  const isFailed = Boolean(initializationError) || initResult === 'failed';

  const content = (
    <>
      {!isFailed ? (
        <LoadingSpinner size="lg" className="border-4" label={label} />
      ) : null}

      <div className="flex flex-col items-center gap-1">
        {isFailed ? (
          // #3561: the whole failed state is one alert region — heading plus
          // detail. `initResult === 'failed'` can arrive with no
          // `initializationError` string, and an empty alert with an
          // aria-hidden heading would leave screen readers with silence.
          <div
            role="alert"
            className="flex flex-col items-center gap-1"
            data-testid="session-loading-failure"
          >
            <div className="text-destructive font-medium">{label}</div>
            {initializationError ? (
              <div className="text-xs text-destructive/80 max-w-sm text-center">
                <span>{initializationError}</span>
              </div>
            ) : initializationStep ? (
              <div className="text-xs text-destructive/80 max-w-sm text-center">
                <span>{initializationStep}</span>
              </div>
            ) : null}
          </div>
        ) : (
          <>
            <div
              className={
                variant === 'blocking'
                  ? 'text-muted-foreground font-medium animate-pulse motion-reduce:animate-none'
                  : 'text-muted-foreground font-medium'
              }
              aria-hidden="true"
              data-testid="session-loading-label"
            >
              {label}
            </div>
            <div className="text-xs text-muted-foreground/90">
              {initializationStep ? (
                <span className="animate-in fade-in slide-in-from-bottom-1 duration-300">
                  {initializationStep}
                </span>
              ) : null}
            </div>
          </>
        )}

        <McpServerStatusList servers={servers} sessionId={sessionId} />

        {/* #3561: in-view recovery actions for the failed state — the only
          recovery before this was a per-MCP-server retry, which does not
          exist when init fails for a non-MCP reason. */}
        {isFailed && (onRetry || onBack) ? (
          <div className="flex items-center gap-2 mt-2">
            {onRetry && sessionId ? (
              <Button
                type="button"
                size="sm"
                onClick={onRetry}
                className="gap-1.5"
              >
                <RotateCcw className="size-3.5" />
                {t('agent.chat.retrySessionStart')}
              </Button>
            ) : null}
            {onBack ? (
              <Button
                type="button"
                size="sm"
                variant="outline"
                onClick={onBack}
                className="gap-1.5"
              >
                <ArrowLeft className="size-3.5" />
                {t('agent.chat.backToSessions')}
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>
    </>
  );

  if (variant === 'blocking') {
    return (
      <div className="flex h-full items-center justify-center p-4">
        {/* #3825: the testid lives on the content wrapper, not on the h-full
          root — WebKit collapses a percentage-height root inside an
          auto-height parent to a zero box, so waitFor on the root timed out
          on macOS (run 52149647363) while the same content is visible (the
          #3601 failure testid sits inside it). */}
        <div
          className="flex flex-col items-center gap-3"
          data-testid="session-loading-overlay"
        >
          {content}
        </div>
      </div>
    );
  }

  return (
    <div className="absolute inset-0 z-20 flex items-center justify-center bg-background/60 backdrop-blur-[1px]">
      <div
        className="flex flex-col items-center gap-3 rounded-xl border border-border/60 bg-background/90 px-6 py-5 shadow-lg"
        data-testid="session-loading-overlay"
      >
        {content}
      </div>
    </div>
  );
}
