import { Button } from '@/components/ui/button';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { useOptionalLLMService } from '@/context/LLMServiceContext';
import {
  useAgentSessionActions,
  useAgentSessionState,
} from '@/context/AgentSessionContext';
import { cn } from '@/lib/utils';
import { RotateCcw, Wrench } from 'lucide-react';
import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import AgentToolsModal from './AgentToolsModal';

/**
 * Session statuses for which the backend refuses `agent_reset_session_tool_override`
 * (same guard as `reload_session`, #3522). Kept in sync with
 * `validate_session_reloadable` in `src-tauri/src/agent/session_manager/reload.rs`.
 */
const BLOCKED_STATUSES = ['busy', 'queued', 'provisioning'] as const;

/**
 * Shows that this session's tools differ from its assistant and offers the
 * Reset action (#3522). Renders nothing when no override is active, so the
 * panel keeps its normal chrome for every other session.
 */
export function SessionToolOverrideNotice() {
  const { t } = useTranslation();
  const { session } = useAgentSessionState();
  const { resetSessionToolOverride } = useAgentSessionActions();
  const llmService = useOptionalLLMService();
  const [isResetting, setIsResetting] = useState(false);
  const [showToolsModal, setShowToolsModal] = useState(false);

  if (!session?.toolOverrideActive) {
    return null;
  }

  const compacting = llmService?.isCompacting(session.id) ?? false;
  const statusBlocked = (BLOCKED_STATUSES as readonly string[]).includes(
    session.status,
  );
  const resetBlocked = compacting || statusBlocked;

  const blockedReason = compacting
    ? t(
        'agent.toolOverride.resetBlockedCompacting',
        'Wait for context compression to finish before resetting.',
      )
    : statusBlocked
      ? t(
          'agent.toolOverride.resetBlockedBusy',
          'Wait for the current turn to finish before resetting.',
        )
      : null;

  const handleReset = async () => {
    if (isResetting || resetBlocked) {
      return;
    }
    setIsResetting(true);
    try {
      await resetSessionToolOverride();
      toast.success(
        t(
          'agent.toolOverride.resetSuccess',
          'Tools reset to the assistant configuration.',
        ),
      );
    } catch (error) {
      toast.error(
        error instanceof Error
          ? error.message
          : t('agent.toolOverride.resetError', 'Failed to reset the tools'),
      );
    } finally {
      setIsResetting(false);
    }
  };

  const resetButton = (
    <Button
      type="button"
      variant="outline"
      size="sm"
      data-testid="tool-override-reset"
      onClick={() => void handleReset()}
      disabled={resetBlocked || isResetting}
      className="h-7 shrink-0 gap-1.5 px-2 text-xs focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
    >
      <RotateCcw className={cn('h-3 w-3', isResetting && 'animate-spin')} />
      {t('agent.toolOverride.reset', 'Reset to assistant defaults')}
    </Button>
  );

  return (
    <div
      data-testid="tool-override-notice"
      role="status"
      className="flex shrink-0 flex-col gap-2 border-b border-border/40 bg-muted/40 px-3 py-2"
    >
      <div className="flex items-start gap-2">
        <Wrench
          className="mt-0.5 h-3.5 w-3.5 shrink-0 text-primary"
          aria-hidden="true"
        />
        <p className="min-w-0 flex-1 text-xs text-muted-foreground">
          {t(
            'agent.toolOverride.description',
            "This session's tools differ from the assistant configuration.",
          )}
        </p>
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {resetBlocked ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <span className="inline-flex">{resetButton}</span>
            </TooltipTrigger>
            <TooltipContent>{blockedReason}</TooltipContent>
          </Tooltip>
        ) : (
          resetButton
        )}
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-testid="tool-override-view-tools"
          onClick={() => setShowToolsModal(true)}
          className="h-7 px-2 text-xs text-muted-foreground hover:text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
        >
          {t('agent.toolOverride.viewTools', 'View tools')}
        </Button>
      </div>

      <AgentToolsModal
        isOpen={showToolsModal}
        onClose={() => setShowToolsModal(false)}
      />
    </div>
  );
}
