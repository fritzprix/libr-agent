import React, { useEffect, useMemo, useState } from 'react';
import AgentSessionHeader from './AgentSessionHeader';
import {
  useAgentSessionActions,
  useAgentSessionState,
} from '@/context/AgentSessionContext';
import {
  useAgentSessionListActions,
  useAgentSessionListState,
} from '@/context/AgentSessionListContext';
import { AGENT_PANEL_IDS, useAgentPanels } from '@/context/AgentPanelsContext';
import { useAgentChatMessages } from '@/context/AgentChatContext';
import { useClipboard } from '@/hooks/useClipboard';
import { SessionFilesPopover } from '@/components/shared/SessionFilesPopover';
import { Button } from '@/components/ui/button';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { KeyRound, PanelRight } from 'lucide-react';
import { toast } from 'sonner';
import { useTranslation } from 'react-i18next';
import { getAgentIntegrationInstruction } from '../lib/pairingInstruction';
import { useScheduledTasks } from '@/features/scheduled-tasks/hooks/useScheduledTasks';
import { HeaderStatusBadges } from './HeaderStatusBadges';
import { PanelAttentionDot } from './PanelAttentionDot';
import { SessionExportMenu } from './SessionExportMenu';

interface AgentChatHeaderProps {
  children?: React.ReactNode;
  assistantName?: string;
}

/** Isolates high-churn message subscription from the header chrome. */
function HeaderSessionExportMenu({ sessionId }: { sessionId: string }) {
  const { messages } = useAgentChatMessages();
  return (
    <SessionExportMenu
      sessionId={sessionId}
      messages={messages}
      showClipboardCopy
    />
  );
}

export function AgentChatHeader({
  children,
  assistantName,
}: AgentChatHeaderProps) {
  const { t } = useTranslation();
  const { session } = useAgentSessionState();
  const { renameSession } = useAgentSessionActions();
  const { toggleBookmark } = useAgentSessionListActions();
  const { sessions, notificationSessions } = useAgentSessionListState();
  const { tasks: scheduledTasks } = useScheduledTasks();
  const { isShellOpen, toggleShell, hasPanelAttention } = useAgentPanels();
  const shellOpen = isShellOpen();
  const shellAttention = AGENT_PANEL_IDS.some((id) => hasPanelAttention(id));
  // #3522: an active tool override lives in the drawer, so the toggle has to
  // say so while the drawer is closed — otherwise the badge is invisible.
  const toolOverrideActive = session?.toolOverrideActive === true;
  const [bookmarkOverride, setBookmarkOverride] = useState<
    boolean | undefined
  >();
  const activeSessionMetadata = useMemo(() => {
    if (!session?.id) {
      return undefined;
    }

    return (
      sessions.find((candidate) => candidate.id === session.id) ??
      notificationSessions.find((candidate) => candidate.id === session.id)
    );
  }, [notificationSessions, session?.id, sessions]);
  const isBookmarked =
    bookmarkOverride ??
    activeSessionMetadata?.isBookmarked ??
    session?.isBookmarked;

  // #3326: a global scheduled task owns its pinned session; mark the header
  // while that session is open.
  const sessionId = session?.id;
  const scheduledTask = useMemo(
    () =>
      sessionId
        ? scheduledTasks.find((task) => task.sessionId === sessionId)
        : undefined,
    [scheduledTasks, sessionId],
  );

  useEffect(() => {
    setBookmarkOverride(undefined);
  }, [activeSessionMetadata?.isBookmarked, session?.id, session?.isBookmarked]);

  const handleToggleBookmark = async () => {
    if (!session?.id) {
      return;
    }

    const nextValue = !(isBookmarked ?? false);
    setBookmarkOverride(nextValue);

    try {
      await toggleBookmark(session.id);
    } catch {
      setBookmarkOverride(undefined);
      toast.error(t('agent.header.bookmarkError', 'Failed to update bookmark'));
    }
  };

  const { copyToClipboard } = useClipboard();

  const handleCopyIntegrationInstruction = async () => {
    try {
      const instruction = getAgentIntegrationInstruction();
      await copyToClipboard(instruction);
      toast.success(
        t(
          'agent.header.integrationInstructionCopied',
          'Integration instructions copied to clipboard. Paste them into your external AI agent.',
        ),
      );
    } catch {
      toast.error(
        t(
          'agent.header.integrationInstructionCopyFailed',
          'Failed to copy integration instructions to clipboard',
        ),
      );
    }
  };

  return (
    <AgentSessionHeader
      assistantName={assistantName}
      onRenameSession={renameSession}
      isBookmarked={isBookmarked ?? false}
      scheduledTask={scheduledTask}
      onToggleBookmark={() => {
        void handleToggleBookmark();
      }}
    >
      {children}
      {session?.id ? <HeaderSessionExportMenu sessionId={session.id} /> : null}

      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              void handleCopyIntegrationInstruction();
            }}
            aria-label={t(
              'agent.header.integrateExternalAgentAria',
              'Integrate into Agent Session (copy instructions)',
            )}
            className="h-7 px-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <KeyRound className="h-4 w-4" />
          </Button>
        </TooltipTrigger>
        <TooltipContent>
          {t(
            'agent.header.integrateExternalAgentTooltip',
            'Integrate into Agent Session (copy instructions)',
          )}
        </TooltipContent>
      </Tooltip>

      <HeaderStatusBadges />

      <Tooltip>
        <TooltipTrigger asChild>
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              toggleShell();
            }}
            aria-label={
              shellAttention
                ? t(
                    'agent.header.toggleShellHasUpdatesAria',
                    'Toggle agent panels (has updates)',
                  )
                : toolOverrideActive
                  ? t(
                      'agent.header.toggleShellToolOverrideAria',
                      'Toggle agent panels (tools differ from the assistant)',
                    )
                  : t('agent.header.toggleShellAria', 'Toggle agent panels')
            }
            aria-controls="agent-side-panel-shell"
            aria-expanded={shellOpen}
            className="relative h-7 px-2 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
          >
            <PanelRight
              className={`h-4 w-4 ${shellOpen ? 'text-primary' : ''}`}
            />
            <PanelAttentionDot
              visible={shellAttention || (toolOverrideActive && !shellOpen)}
            />
          </Button>
        </TooltipTrigger>
        <TooltipContent>
          {shellAttention
            ? t(
                'agent.header.toggleShellTooltip',
                'Toggle agent panels (⌘⇧K / Ctrl+Shift+K)',
              )
            : toolOverrideActive
              ? t(
                  'agent.toolOverride.indicatorTooltip',
                  "This session's tools differ from the assistant configuration.",
                )
              : t(
                  'agent.header.toggleShellTooltip',
                  'Toggle agent panels (⌘⇧K / Ctrl+Shift+K)',
                )}
        </TooltipContent>
      </Tooltip>

      {session?.id ? (
        <SessionFilesPopover key={session.id} sessionId={session.id} />
      ) : null}
    </AgentSessionHeader>
  );
}
