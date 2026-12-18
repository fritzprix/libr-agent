import type { useAgentChatState } from '@/context/AgentChatContext';
import type { LlmRetryState } from '@/context/agent-session/types';
import { Button } from '@/components/ui/button';
import LoadingSpinner from '@/components/ui/LoadingSpinner';
import type { MessageError } from '@/models/chat';
import {
  AlertCircle,
  Clock,
  DatabaseZap,
  Info,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  Shield,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import {
  ERROR_GUIDE_FALLBACKS,
  getErrorGuide,
} from '@/components/shared/errorGuide';

export function shouldShowWorkflowBanner({
  error,
  llmError,
  awaitingCompact,
  compacting,
  hasPendingApprovals,
  workflowStatus,
}: {
  error: MessageError | null;
  llmError: MessageError | null;
  awaitingCompact: boolean;
  compacting: boolean;
  hasPendingApprovals: boolean;
  workflowStatus: ReturnType<typeof useAgentChatState>['workflowStatus'];
}): boolean {
  return (
    Boolean(error || llmError) ||
    awaitingCompact ||
    compacting ||
    hasPendingApprovals ||
    workflowStatus !== 'idle'
  );
}

export interface StatusBarWorkflowBannerProps {
  workflowStatus: ReturnType<typeof useAgentChatState>['workflowStatus'];
  error: MessageError | null;
  llmError: MessageError | null;
  /** #3398: the automatic-retry notice while a failed call retries itself. */
  llmRetry: LlmRetryState | null;
  awaitingCompact: boolean;
  compacting: boolean;
  hasPendingApprovals: boolean;
  isRetrying: boolean;
  isResuming: boolean;
  onRetry: () => void;
  onResume: () => void;
  visible?: boolean;
}

export function StatusBarWorkflowBanner({
  workflowStatus,
  error,
  llmError,
  llmRetry,
  awaitingCompact,
  compacting,
  hasPendingApprovals,
  isRetrying,
  isResuming,
  onRetry,
  onResume,
  visible,
}: StatusBarWorkflowBannerProps) {
  const { t } = useTranslation();

  const getStatusConfig = () => {
    if (error || llmError) {
      const activeError = error ?? llmError;
      // #3397: the banner summarizes every error with the same guide title
      // the error bubble shows; the bubble holds the actions, so the banner
      // offers no Retry here.
      const guide = getErrorGuide(activeError);
      const guideFallback = ERROR_GUIDE_FALLBACKS[guide.key];
      return {
        icon: <AlertCircle className="w-4 h-4" />,
        text: t(`errorBubble.guide.${guide.key}.title`, guideFallback.title),
        className:
          guide.tone === 'orange'
            ? 'bg-warning/10 border-warning/20 text-warning-foreground'
            : 'bg-destructive/10 border-destructive/20 text-destructive',
        showRetry: false,
        showResume: false,
      };
    }

    // Compact-specific states take priority over generic 'busy'
    if (awaitingCompact) {
      return {
        icon: <Loader2 className="w-4 h-4 animate-spin" />,
        text: t('agent.statusBar.statusAwaitingCompact'),
        className:
          'bg-blue-500/10 border-blue-500/20 text-blue-700 dark:text-blue-400',
        showRetry: false,
        showResume: false,
      };
    }

    if (compacting) {
      return {
        icon: (
          <DatabaseZap className="w-4 h-4 animate-pulse text-muted-foreground" />
        ),
        text: t('agent.statusBar.statusCompacting'),
        className: 'bg-secondary/50 border-border text-muted-foreground',
        showRetry: false,
        showResume: false,
      };
    }

    if (hasPendingApprovals) {
      return {
        icon: <Shield className="w-4 h-4" />,
        text: t(
          'agent.statusBar.statusAwaitingApproval',
          'Awaiting approval — review pending tool actions.',
        ),
        className:
          'bg-amber-500/10 border-amber-500/20 text-amber-800 dark:text-amber-300',
        showRetry: false,
        showResume: false,
      };
    }

    // The client retries the failed call on its own (#3398): a neutral line
    // with priority over busy and queued, cleared when the answer starts or
    // the turn ends. Errors above keep priority; an answer that starts also
    // clears the state, so this branch never fights a real error.
    if (llmRetry) {
      return {
        icon: <RefreshCw className="w-4 h-4 animate-spin" />,
        text: t('agent.statusBar.statusReconnecting', {
          attempt: llmRetry.attempt,
          maxRetries: llmRetry.maxRetries,
        }),
        className: 'bg-secondary/50 border-border text-muted-foreground',
        showRetry: false,
        showResume: false,
      };
    }

    switch (workflowStatus) {
      case 'idle':
        return {
          icon: <Info className="w-4 h-4" />,
          text: t('agent.statusBar.statusIdle'),
          className: 'bg-secondary/50 border-border text-foreground',
          showRetry: false,
          showResume: false,
        };
      case 'busy':
        return {
          icon: <Loader2 className="w-4 h-4 animate-spin" />,
          text: t('agent.statusBar.statusBusy'),
          // Neutral, not warning (#3398): the user has nothing to do here.
          className: 'bg-secondary/50 border-border text-muted-foreground',
          showRetry: false,
          showResume: false,
        };
      case 'queued':
        return {
          icon: (
            <Clock className="w-4 h-4 text-muted-foreground animate-pulse" />
          ),
          text: t(
            'agent.statusBar.statusQueued',
            'Queued (Waiting for available agent slot...)',
          ),
          // Neutral, not warning (#3398): waiting for a slot is not a fault.
          className: 'bg-secondary/50 border-border text-muted-foreground',
          showRetry: false,
          showResume: false,
        };
      case 'paused':
        return {
          icon: <Pause className="w-4 h-4" />,
          text: t('agent.statusBar.statusPaused'),
          className: 'bg-secondary/50 border-border text-foreground',
          showRetry: false,
          showResume: true,
        };
      case 'error':
        return {
          icon: <AlertCircle className="w-4 h-4" />,
          text: t('agent.statusBar.statusWorkflowError'),
          className: 'bg-destructive/10 border-destructive/20 text-destructive',
          showRetry: true,
          showResume: false,
        };
      default:
        return {
          icon: <Info className="w-4 h-4" />,
          text: t('agent.statusBar.statusUnknown', { status: workflowStatus }),
          className: 'bg-muted/50 border-border text-muted-foreground',
          showRetry: false,
          showResume: false,
        };
    }
  };

  const isVisible =
    visible !== undefined
      ? visible
      : shouldShowWorkflowBanner({
          error,
          llmError,
          awaitingCompact,
          compacting,
          hasPendingApprovals,
          workflowStatus,
        });

  if (!isVisible) {
    return null;
  }

  const config = getStatusConfig();
  // #3562: the banner is the live status surface, so it carries a live
  // region and its role follows the tone: errors interrupt, everything else
  // waits. The chat-stream announcer (#3558) only speaks finished messages
  // and turn completion, so the two regions never double-read a transition.
  const isErrorState = Boolean(error || llmError);

  return (
    <div
      data-testid="agent-workflow-status"
      data-workflow-status={workflowStatus}
      role={isErrorState ? 'alert' : 'status'}
      aria-live={isErrorState ? 'assertive' : 'polite'}
      className={`flex items-center justify-between px-4 py-1.5 ${config.className}`}
    >
      <div className="flex items-center gap-2">
        {config.icon}
        <span className="text-sm">{config.text}</span>
      </div>
      {config.showRetry ? (
        <Button
          size="sm"
          variant="outline"
          onClick={onRetry}
          className="h-7"
          disabled={isRetrying}
        >
          {isRetrying ? (
            <LoadingSpinner size="sm" className="mr-1" />
          ) : (
            <RefreshCw className="w-3 h-3 mr-1" />
          )}
          {isRetrying
            ? t('agent.statusBar.retrying')
            : t('agent.statusBar.retry')}
        </Button>
      ) : null}
      {config.showResume ? (
        <Button
          size="sm"
          variant="outline"
          onClick={onResume}
          className="h-7"
          disabled={isResuming}
        >
          {isResuming ? (
            <LoadingSpinner size="sm" className="mr-1" />
          ) : (
            <Play className="w-3 h-3 mr-1" />
          )}
          {isResuming
            ? t('agent.statusBar.resuming')
            : t('agent.statusBar.continue')}
        </Button>
      ) : null}
    </div>
  );
}
