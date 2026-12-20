import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui';
import LoadingSpinner from '@/components/ui/LoadingSpinner';
import { useAgentSessionState } from '@/context/AgentSessionContext';
import { retryFailedMcpServers } from '@/context/agent-session/mcpServerFailureFeedback';
import { useSessionAgentTools } from '@/features/agent/hooks/useSessionAgentTools';
import { isBuiltinTool } from '@/lib/tool-call-utils';
import { cn } from '@/lib/utils';
import { AlertTriangle, RotateCcw, Wrench } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import AgentToolsModal from '../AgentToolsModal';
import { STATUS_BAR_PILL_CLASS } from './statusBarChrome';

// Each failed-server error line in the Retry tooltip is cut at this length so
// one verbose backend error cannot push the rest out of the tooltip.
const TOOLTIP_ERROR_MAX_CHARS = 200;

export function StatusBarToolsControl() {
  const { t } = useTranslation();
  const [showToolsModal, setShowToolsModal] = useState(false);
  const [retrying, setRetrying] = useState(false);
  const { session, runtimeState } = useAgentSessionState();
  const sessionId = session?.id;

  // Failed MCP servers stay retryable for as long as the session is open, not only while the
  // loading overlay or a toast is on screen.
  const failedServers = useMemo(
    () => runtimeState.servers.filter((server) => server.status === 'failed'),
    [runtimeState.servers],
  );
  const failedServerNames = useMemo(
    () => failedServers.map((server) => server.name),
    [failedServers],
  );

  const retryFailedServers = async () => {
    if (!sessionId || retrying) return;
    setRetrying(true);
    try {
      await retryFailedMcpServers(sessionId, failedServerNames);
    } catch (error) {
      toast.error(error instanceof Error ? error.message : String(error));
    } finally {
      setRetrying(false);
    }
  };

  // Single Source of Truth: Fetch filtered tools from Rust backend
  const {
    availableTools,
    isLoading: toolsLoading,
    error: toolsError,
  } = useSessionAgentTools();

  // Categorize tools by type
  const { builtinTools, externalTools } = useMemo(() => {
    const builtin = availableTools.filter((tool) => isBuiltinTool(tool.name));
    const external = availableTools.filter((tool) => !isBuiltinTool(tool.name));
    return { builtinTools: builtin, externalTools: external };
  }, [availableTools]);

  const getToolsDisplayText = () => {
    if (toolsLoading) return t('agent.statusBar.loadingTools');
    if (toolsError) return t('agent.statusBar.toolsError');

    const totalCount = availableTools.length;
    const mcpCount = externalTools.length;

    // `{{totalCount}}({{mcpCount}}) ... builtin {{builtinCount}}` repeated the same number
    // when no external tools were active and left `(0)` unlabeled (#3464). Show one count,
    // and name the tool-server contribution only when it exists.
    if (mcpCount === 0) {
      return t('agent.statusBar.toolsCount', { count: totalCount });
    }
    return t('agent.statusBar.toolsCountWithMcp', {
      count: totalCount,
      mcpCount,
    });
  };

  const getToolsColor = () => {
    // Soft-pill status bar (#3532): muted by default; color only for state.
    if (toolsLoading) return 'text-warning';
    if (toolsError) return 'text-destructive';
    return 'text-muted-foreground';
  };

  const getToolsIcon = () => {
    if (toolsLoading) return <LoadingSpinner className="w-3 h-3" />;
    if (toolsError) return <AlertTriangle className="w-3.5 h-3.5" />;
    return <Wrench size={14} />;
  };

  return (
    <>
      <div className={cn(STATUS_BAR_PILL_CLASS, 'gap-2')}>
        <span className="text-xs text-muted-foreground">
          {t('agent.statusBar.toolsLabel')}
        </span>
        <Tooltip>
          <TooltipTrigger asChild>
            <span
              className={cn(
                'inline-block',
                toolsLoading && 'cursor-not-allowed',
              )}
            >
              <button
                type="button"
                data-testid="tools-count-button"
                onClick={() => setShowToolsModal(true)}
                className={cn(
                  'text-xs flex items-center gap-1 cursor-pointer rounded-sm transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none',
                  getToolsColor(),
                  toolsLoading && 'opacity-50',
                )}
                disabled={toolsLoading}
              >
                {getToolsIcon()} {getToolsDisplayText()}
              </button>
            </span>
          </TooltipTrigger>
          <TooltipContent side="bottom" align="end">
            {toolsError ? (
              toolsError
            ) : (
              <>
                {!toolsLoading && (
                  <span className="block">
                    {t('agent.statusBar.toolsBreakdown', {
                      builtinCount: builtinTools.length,
                      mcpCount: externalTools.length,
                    })}
                  </span>
                )}
                <span className="block">
                  {t('agent.statusBar.viewToolsTitle')}
                </span>
              </>
            )}
          </TooltipContent>
        </Tooltip>
        {externalTools.length > 0 ? (
          <span
            data-testid="status-bar-mcp-tools-present"
            className="sr-only"
            aria-hidden="true"
          />
        ) : null}
        {session?.toolOverrideActive ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                data-testid="status-bar-tool-override-indicator"
                onClick={() => setShowToolsModal(true)}
                className="text-xs flex items-center gap-1 cursor-pointer rounded-sm text-primary hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              >
                <Wrench className="w-3 h-3" aria-hidden="true" />
                {t('agent.toolOverride.indicatorLabel', 'Adjusted')}
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom" align="end">
              {t(
                'agent.toolOverride.indicatorTooltip',
                "This session's tools differ from the assistant configuration.",
              )}
            </TooltipContent>
          </Tooltip>
        ) : null}
        {sessionId && failedServerNames.length > 0 ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                data-testid="retry-failed-mcp-servers"
                onClick={() => void retryFailedServers()}
                disabled={retrying}
                className="text-xs flex items-center gap-1 cursor-pointer rounded-sm text-destructive hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none disabled:opacity-50"
              >
                <RotateCcw
                  className={cn('size-3', retrying && 'animate-spin')}
                />
                {t('common.retry', 'Retry')} ({failedServerNames.length})
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom" align="end">
              <div className="flex flex-col">
                {failedServers.map((server) => {
                  const error = server.error?.trim() ?? '';
                  const detail =
                    error.length > TOOLTIP_ERROR_MAX_CHARS
                      ? `${error.slice(0, TOOLTIP_ERROR_MAX_CHARS)}…`
                      : error;
                  return (
                    <span key={server.name}>
                      {server.name}
                      {detail ? `: ${detail}` : ''}
                    </span>
                  );
                })}
              </div>
            </TooltipContent>
          </Tooltip>
        ) : null}
      </div>

      <AgentToolsModal
        isOpen={showToolsModal}
        onClose={() => setShowToolsModal(false)}
      />
    </>
  );
}
