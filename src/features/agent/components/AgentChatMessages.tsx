import {
  createContext,
  useContext,
  type ComponentPropsWithoutRef,
  forwardRef,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { Virtuoso, type Components } from 'react-virtuoso';
import { useAgentChat } from '@/context/AgentChatContext';
import { useAgentSession } from '@/context/AgentSessionContext';
import { useLLMService } from '@/context/LLMServiceContext';
import { useAgentResourceAttachment } from '@/features/agent/hooks/useAgentResourceAttachment';
import { useFileRefetcher } from '@/features/agent/hooks/useFileRefetcher';
import {
  useMessageGrouping,
  type GroupedMessage,
} from '@/hooks/useMessageGrouping';
import { AgentMessageBubble } from './AgentMessageBubble';
import { ErrorBubble } from '@/components/shared/ErrorBubble';
import { LiveAnnouncer } from '@/components/shared/LiveAnnouncer';
import { CompactEventDivider } from './shared/CompactEventDivider';
import { ChevronDown, ShieldAlert } from 'lucide-react';
import { Button } from '@/components/ui/button';
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from '@/components/ui/tooltip';
import { cn } from '@/lib/utils';
import { forkSession } from '@/lib/backend/session-crud';
import { useSettings } from '@/hooks/use-settings';
import type { MessageLayoutStyle } from '@/lib/services/settings-service';

// Submodule imports
import {
  SCROLL_TO_LATEST_BUTTON_OFFSET,
  type AgentChatVirtuosoContext,
} from './agent-chat-messages/types';
import {
  getGroupedMessageVirtuosoKey,
  setForwardedRef,
  renderVirtualPlaceholder,
  groupedMessageContainsBoundary,
} from './agent-chat-messages/utils';
import { useAgentChatScroll } from './agent-chat-messages/hooks/useAgentChatScroll';
import { useChatLiveAnnouncement } from './agent-chat-messages/hooks/useChatLiveAnnouncement';
import {
  AgentChatMessagesList,
  AgentChatMessagesHeader,
  AgentChatMessagesFooter,
} from './agent-chat-messages/components/VirtuosoListComponents';

const ScrollerContext = createContext<{
  setScrollerElement: (node: HTMLDivElement | null) => void;
  logScrollState: (
    event: string,
    extra?: Record<string, boolean | number | string | undefined>,
  ) => void;
} | null>(null);

const AgentChatMessagesScroller = forwardRef<
  HTMLDivElement,
  ComponentPropsWithoutRef<'div'>
>(function AgentChatMessagesScroller({ className, style, ...props }, ref) {
  const context = useContext(ScrollerContext);
  return (
    <div
      {...props}
      ref={(node) => {
        if (context) {
          context.setScrollerElement(node);
          context.logScrollState('scroller-ref:set', {
            hasNode: !!node,
          });
        }
        setForwardedRef(ref, node);
      }}
      className={cn('agent-chat-scrollbar', className)}
      style={{
        ...style,
        overflowAnchor: 'none',
      }}
    />
  );
});

const VIRTUOSO_COMPONENTS: Components<
  GroupedMessage,
  AgentChatVirtuosoContext
> = {
  Footer: AgentChatMessagesFooter,
  Header: AgentChatMessagesHeader,
  List: AgentChatMessagesList,
  Scroller: AgentChatMessagesScroller,
};

const VIRTUOSO_INCREASE_VIEWPORT_BY = { top: 640, bottom: 960 } as const;

// Re-export public functions to preserve the stable external API of the file
export {
  shouldShowAnalysisLoader,
  getPrependedFirstItemIndex,
  getInitialTopMostItemIndex,
  getVisualBottomThreshold,
  isPinnedToBottom,
  getGroupedMessageVirtuosoKey,
} from './agent-chat-messages/utils';

export function AgentChatMessages() {
  const { t } = useTranslation();
  const {
    messages,
    error,
    llmError,
    retryAfterModelChange,
    requestOpenModelPicker,
    retryMessage,
    regenerateLastTurn,
    workflowStatus,
  } = useAgentChat();
  const {
    session,
    pendingApprovals,
    respondToToolApproval,
    executionMode,
    hasOlderMessages,
    isLoadingOlderMessages,
    loadOlderMessages,
  } = useAgentSession();
  const { getCompactedRange } = useLLMService();
  const {
    value: { display },
  } = useSettings();
  const messageLayout: MessageLayoutStyle =
    display?.messageLayout ?? 'document';
  const toolDetailLevel = display?.toolDetailLevel ?? 'simple';

  // Compact range for divider rendering (null if no compaction has occurred)
  const compactedRange = session?.id
    ? getCompactedRange(session.id)
    : undefined;
  const { refetchSessionFiles } = useAgentResourceAttachment();

  // #3638: fork the current session at the clicked message and open the new
  // session. A failed fork throws; MessageActionBar shows the error toast.
  const navigate = useNavigate();
  const handleFork = useCallback(
    async (messageId: string) => {
      if (!session?.id) {
        return;
      }
      const newSessionId = await forkSession(session.id, messageId);
      navigate(`/agent/${newSessionId}`);
    },
    [navigate, session?.id],
  );

  useFileRefetcher({ messages, refetchSessionFiles });

  // Group messages for display
  const { groupedMessages, toolResultsMap } = useMessageGrouping(
    messages,
    compactedRange?.toId,
  );

  const latestMessage = messages[messages.length - 1];

  // Get assistant name for message (Agent V2 uses generic "Agent" label)
  const assistantName = session?.assistant?.name || 'Agent';

  const {
    virtuosoRef,
    footerEndRef,
    setScrollerElement,
    effectiveFirstItemIndex,
    isPinned,
    handleVirtuosoAtBottomStateChange,
    handleTotalListHeightChanged,
    handleManualScrollToBottom,
    handleReachTop,
    handleManualLoadOlder,
    initialTopMostItemIndex,
    bottomThreshold,
    logScrollState,
  } = useAgentChatScroll({
    groupedMessages,
    sessionId: session?.id,
    latestMessage,
    workflowStatus,
    pendingApprovals,
    agentError: error,
    agentLlmError: llmError,
    isLoadingOlderMessages,
    hasOlderMessages,
    loadOlderMessages,
  });

  const compactedEvent = useMemo(() => {
    if (!compactedRange) {
      return undefined;
    }

    let toIndex = -1;
    for (let i = messages.length - 1; i >= 0; i--) {
      const id = messages[i]?.id;
      if (id === compactedRange.toId) {
        toIndex = i;
        break;
      }
    }

    if (toIndex === -1) {
      return undefined;
    }

    return {
      latestIncludedPreview: compactedRange.latestIncludedPreview,
      condensedCount: compactedRange.condensedCount,
      summary: compactedRange.summary,
    };
  }, [compactedRange, messages]);

  const virtuosoContext = useMemo<AgentChatVirtuosoContext>(
    () => ({
      agentError: error,
      agentLlmError: llmError,
      retryAfterModelChange,
      requestOpenModelPicker,
      footerEndRef,
      hasOlderMessages,
      isLoadingOlderMessages,
      latestMessage,
      loadingOlderLabel: t(
        'agent.messages.loadingOlder',
        'Loading older messages...',
      ),
      onLoadOlderMessages: handleManualLoadOlder,
      pendingApprovals,
      respondToToolApproval,
      retryMessage,
      scrollToLoadOlderLabel: t(
        'agent.messages.scrollToLoadOlder',
        'Load older messages',
      ),
      sessionAssistantName: assistantName,
      workflowStatus,
      executionMode,
      messageLayout,
    }),
    [
      error,
      llmError,
      retryAfterModelChange,
      requestOpenModelPicker,
      hasOlderMessages,
      isLoadingOlderMessages,
      latestMessage,
      handleManualLoadOlder,
      t,
      pendingApprovals,
      respondToToolApproval,
      retryMessage,
      assistantName,
      workflowStatus,
      executionMode,
      messageLayout,
    ],
  );

  const latestGroupedMessageId =
    groupedMessages[groupedMessages.length - 1]?.message.id;
  const canRegenerateLatest =
    workflowStatus === 'idle' &&
    !!latestGroupedMessageId &&
    groupedMessages[groupedMessages.length - 1]?.message.role !== 'user';

  const renderMessageGroup = useCallback(
    (_index: number, groupedMessage: GroupedMessage) => {
      // Nested auto-scroll (thinking / resources) only for the latest / streaming
      // bubble while the list is stick-to-bottom. Passing isPinned to every
      // historical bubble breaks AgentMessageBubble memoization on scroll.
      const isLatestOrStreaming =
        groupedMessage.message.id === latestGroupedMessageId ||
        !!groupedMessage.message.isStreaming;
      const followChatScroll = isPinned && isLatestOrStreaming;
      const canRegenerate =
        canRegenerateLatest &&
        groupedMessage.message.id === latestGroupedMessageId;
      const isCompactBoundary = groupedMessageContainsBoundary(
        groupedMessage,
        compactedRange?.toId,
      );

      const compactDivider = isCompactBoundary ? (
        <CompactEventDivider
          key={`compact-divider-${groupedMessage.message.id}`}
          latestIncludedPreview={compactedEvent?.latestIncludedPreview}
          condensedCount={compactedEvent?.condensedCount}
          summary={compactedEvent?.summary}
        />
      ) : null;

      if (groupedMessage.type === 'tool_group') {
        return (
          // Use padding (not margin) for inter-item gap — Virtuoso's size
          // observer ignores vertical margins and mis-corrects scrollTop on
          // upward scroll, flashing above-viewport bubbles into view.
          <div className="pb-6">
            <AgentMessageBubble
              message={groupedMessage.message}
              assistantName={assistantName}
              toolResultsMap={toolResultsMap}
              groupedToolCalls={groupedMessage.toolGroup.calls}
              groupedMessages={groupedMessage.messages}
              followChatScroll={followChatScroll}
              messageLayout={messageLayout}
              toolDetailLevel={toolDetailLevel}
              canRegenerate={canRegenerate}
              onRegenerate={regenerateLastTurn}
              onFork={handleFork}
              // #3638: a real tool_group keeps only the assistant message in
              // `messages`; the consumed tool result ids are recorded in
              // `coveredMessageIds`. Fork at the last covered id (the last
              // tool result) so the fork keeps the whole tool chain.
              forkPointMessageId={
                groupedMessage.coveredMessageIds[
                  groupedMessage.coveredMessageIds.length - 1
                ]
              }
            />
            {compactDivider}
          </div>
        );
      }

      if (groupedMessage.type === 'tool_error_group') {
        return (
          <div className="pb-6">
            <AgentMessageBubble
              message={groupedMessage.message}
              assistantName={assistantName}
              groupedMessages={groupedMessage.messages}
              followChatScroll={followChatScroll}
              toolErrorGroup={true}
              messageLayout={messageLayout}
              toolDetailLevel={toolDetailLevel}
              canRegenerate={canRegenerate}
              onRegenerate={regenerateLastTurn}
              onFork={handleFork}
            />
            {compactDivider}
          </div>
        );
      }

      if (groupedMessage.message.error) {
        return (
          <div className="pb-6">
            <div className="self-start py-2">
              <ErrorBubble
                error={groupedMessage.message.error}
                onRetry={retryMessage}
                onChangeModel={requestOpenModelPicker}
              />
            </div>
            {compactDivider}
          </div>
        );
      }

      const msg = groupedMessage.message;
      const hasContent = msg?.content && msg.content.length > 0;
      const hasThinking = !!msg?.thinking;
      const hasToolCalls = msg?.tool_calls && msg.tool_calls.length > 0;

      if (
        !msg ||
        (!hasContent &&
          !hasThinking &&
          !hasToolCalls &&
          workflowStatus === 'busy')
      ) {
        return renderVirtualPlaceholder();
      }

      return (
        <div className="pb-6">
          <AgentMessageBubble
            message={msg}
            assistantName={assistantName}
            followChatScroll={followChatScroll}
            messageLayout={messageLayout}
            toolDetailLevel={toolDetailLevel}
            canRegenerate={canRegenerate}
            onRegenerate={regenerateLastTurn}
            onFork={handleFork}
          />
          {compactDivider}
        </div>
      );
    },
    [
      assistantName,
      canRegenerateLatest,
      compactedEvent,
      compactedRange?.toId,
      handleFork,
      isPinned,
      latestGroupedMessageId,
      messageLayout,
      regenerateLastTurn,
      retryMessage,
      toolDetailLevel,
      toolResultsMap,
      workflowStatus,
    ],
  );

  const scrollerContextValue = useMemo(
    () => ({ setScrollerElement, logScrollState }),
    [setScrollerElement, logScrollState],
  );

  // #3558: one sentence per finished message, so a screen reader hears the
  // turn progress without reading the streamed tokens.
  const liveAnnouncement = useChatLiveAnnouncement({
    sessionId: session?.id,
    messages,
    workflowStatus,
    describeAssistantReply: (text) =>
      t('agent.messages.liveReply', 'Agent replied: {{text}}', { text }),
    describeAssistantReplyEmpty: () =>
      t('agent.messages.liveReplyEmpty', 'Agent finished with no text.'),
    describeToolResult: (toolName) =>
      t('agent.messages.liveToolResult', 'Tool {{tool}} finished.', {
        tool: toolName,
      }),
    describeToolResultUnnamed: () =>
      t('agent.messages.liveToolResultUnnamed', 'A tool finished.'),
    turnComplete: t('agent.messages.liveTurnComplete', 'Agent turn complete.'),
  });

  // #3579: keyboard traversal stops on message groups. ArrowUp/ArrowDown move
  // the roving focus stop between the mounted groups and speak the position
  // through the same live region the stream announcer uses (#3558). Groups
  // Virtuoso has unmounted are not stops yet: scroll to them first, then
  // arrow in — a documented virtualization reachability limit.
  const [rovingMessageIndex, setRovingMessageIndex] = useState(0);
  const [navigationAnnouncement, setNavigationAnnouncement] = useState('');
  // #3622 G1.1: the announcement needs the FULL group count, but the keydown
  // effect must not re-register on every message change — keep a render-synced
  // ref instead of closing over `groupedMessages`.
  const groupedCountRef = useRef(groupedMessages.length);
  groupedCountRef.current = groupedMessages.length;
  useEffect(() => {
    // A finished-message announcement supersedes a navigation one.
    setNavigationAnnouncement('');
  }, [liveAnnouncement]);
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
      if (
        event.defaultPrevented ||
        event.altKey ||
        event.ctrlKey ||
        event.metaKey
      ) {
        return;
      }
      const target = event.target as HTMLElement | null;
      // Only inside the message list, never while typing in a field.
      if (!target?.closest?.('[data-testid="agent-chat-messages"]')) return;
      if (
        target.closest(
          'input, textarea, [contenteditable="true"], [role="combobox"]',
        )
      ) {
        return;
      }
      const stops = Array.from(
        document.querySelectorAll<HTMLElement>('[data-message-index]'),
      );
      if (stops.length === 0) return;
      const activeIndex = stops.findIndex(
        (stop) =>
          stop === document.activeElement ||
          stop.contains(document.activeElement),
      );
      const current =
        activeIndex >= 0
          ? activeIndex
          : stops.findIndex((stop) => stop.tabIndex === 0);
      const next =
        event.key === 'ArrowDown'
          ? Math.min(current + 1, stops.length - 1)
          : Math.max(current - 1, 0);
      if (current < 0 || next === current) return;
      event.preventDefault();
      const focusedStop = stops[next];
      focusedStop.focus();
      // #3622 G1.1: Virtuoso mounts a slice of the conversation, so the DOM
      // array position `next` is not the group index. The roving `tabIndex`
      // and the announcement both compare against `data-message-index`.
      const parsed = Number(focusedStop.dataset.messageIndex);
      const groupIndex = Number.isNaN(parsed) ? next : parsed;
      setRovingMessageIndex(groupIndex);
      setNavigationAnnouncement(
        t(
          'agent.messages.liveMessagePosition',
          'Message {{index}} of {{count}}',
          {
            index: groupIndex + 1,
            count: groupedCountRef.current,
          },
        ),
      );
    };
    document.addEventListener('keydown', onKeyDown);
    return () => document.removeEventListener('keydown', onKeyDown);
  }, [t]);

  return (
    <ScrollerContext.Provider value={scrollerContextValue}>
      <div
        data-testid="agent-chat-messages"
        className="relative flex-1 flex flex-col min-h-0 min-w-0 overflow-hidden"
      >
        <LiveAnnouncer
          message={navigationAnnouncement || liveAnnouncement}
          data-testid="agent-chat-live-announcer"
        />
        <Virtuoso
          key={session?.id ?? 'agent-chat'}
          ref={virtuosoRef}
          className="flex-1"
          style={{ height: '100%' }}
          data={groupedMessages}
          components={VIRTUOSO_COMPONENTS}
          computeItemKey={(_, groupedMessage) =>
            getGroupedMessageVirtuosoKey(groupedMessage)
          }
          context={virtuosoContext}
          firstItemIndex={effectiveFirstItemIndex}
          initialTopMostItemIndex={initialTopMostItemIndex}
          atBottomThreshold={bottomThreshold}
          atBottomStateChange={handleVirtuosoAtBottomStateChange}
          followOutput={false}
          // Chat starts at LAST via initialTopMostItemIndex. Without this,
          // scrolling up into never-measured variable-height rows briefly
          // paints those above-viewport bubbles then corrects (virtuoso#1096).
          skipAnimationFrameInResizeObserver
          increaseViewportBy={VIRTUOSO_INCREASE_VIEWPORT_BY}
          startReached={handleReachTop}
          totalListHeightChanged={handleTotalListHeightChanged}
          itemContent={(index: number, groupedMessage: GroupedMessage) => (
            // #3579: each message group is one keyboard traversal stop with a
            // roving tabIndex so the list exposes exactly one Tab stop.
            <div
              data-message-index={index}
              tabIndex={rovingMessageIndex === index ? 0 : -1}
              onFocus={() => setRovingMessageIndex(index)}
            >
              {renderMessageGroup(index, groupedMessage)}
            </div>
          )}
        />
        {pendingApprovals.length > 0 && !isPinned ? (
          <div className="pointer-events-none absolute inset-x-0 top-3 z-20 flex justify-center px-4">
            <Button
              type="button"
              size="sm"
              variant="secondary"
              className="pointer-events-auto gap-2 shadow-lg"
              onClick={handleManualScrollToBottom}
            >
              <ShieldAlert className="size-4 text-warning" />
              <span>
                {t('agent.messages.pendingApprovalsJump', {
                  count: pendingApprovals.length,
                  defaultValue:
                    '{{count}} tools awaiting approval — jump to respond',
                })}
              </span>
            </Button>
          </div>
        ) : null}
        {!isPinned && (
          <div
            className="pointer-events-none absolute z-20"
            style={{
              right: '1.5rem',
              bottom: `calc(var(--agent-chat-composer-overlap, 64px) + ${SCROLL_TO_LATEST_BUTTON_OFFSET}px)`,
            }}
          >
            <Tooltip>
              <TooltipTrigger asChild>
                <Button
                  type="button"
                  size="icon"
                  className="pointer-events-auto size-10 rounded-full shadow-lg"
                  aria-label={t(
                    'agent.messages.scrollToLatest',
                    'Scroll to latest',
                  )}
                  onClick={handleManualScrollToBottom}
                >
                  <ChevronDown className="size-4" />
                </Button>
              </TooltipTrigger>
              <TooltipContent>
                {t('agent.messages.scrollToLatest', 'Scroll to latest')}
              </TooltipContent>
            </Tooltip>
          </div>
        )}
      </div>
    </ScrollerContext.Provider>
  );
}
