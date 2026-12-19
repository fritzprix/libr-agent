import { forwardRef } from 'react';
import { type ListProps } from 'react-virtuoso';
import { Bot } from 'lucide-react';
import { ErrorBubble } from '@/components/shared/ErrorBubble';
import { AnalysisLoader } from '@/features/agent/components/shared';
import { PendingApprovalWidget } from '@/features/agent/components/PendingApprovalWidget';
import {
  DOCUMENT_CONTENT_RAIL_CLASS,
  isDocumentMessageLayout,
} from '@/features/agent/lib/message-layout';
import { cn } from '@/lib/utils';
import { shouldShowAnalysisLoader } from '../utils';
import {
  CHAT_COMPOSER_CLEARANCE,
  CHAT_LIST_HEADER_MIN_HEIGHT_PX,
  type AgentChatVirtuosoContextProps,
} from '../types';

export const AgentChatMessagesList = forwardRef<
  HTMLDivElement,
  ListProps & AgentChatVirtuosoContextProps
>(function AgentChatMessagesList(props, ref) {
  const { children, style, context, ...domProps } = props;
  const isDocumentMode = isDocumentMessageLayout(context.messageLayout);
  // Document mode: keep a small gutter; bubble mode: match classic 16px rail.
  const horizontalPadding = isDocumentMode ? '24px' : '16px';
  // #3558: the stream is a log to assistive tech, and it is busy while the
  // agent is still writing (so a reader does not crawl half-written bubbles).
  const isGenerating =
    context.workflowStatus === 'busy' || context.workflowStatus === 'queued';

  return (
    <div
      {...domProps}
      ref={ref}
      role="log"
      // `role="log"` implies aria-live="polite"; turn it off here because the
      // list is virtualized — scrolling mounts and unmounts items, which would
      // announce old messages — and because the dedicated announcer
      // (`agent-chat-live-announcer`) already speaks one sentence per finished
      // message. Without this, each new message is announced twice.
      aria-live="off"
      aria-busy={isGenerating || undefined}
      style={{
        // Preserve Virtuoso's paddingTop/paddingBottom — they are the
        // virtualization offsets for off-screen items, not visual chrome.
        ...style,
        paddingLeft: horizontalPadding,
        paddingRight: horizontalPadding,
      }}
    >
      {children}
    </div>
  );
});

export function AgentChatMessagesHeader({
  context,
}: AgentChatVirtuosoContextProps) {
  const showOlderMessagesHint =
    context.hasOlderMessages || context.isLoadingOlderMessages;
  const canLoadOlder =
    context.hasOlderMessages && !context.isLoadingOlderMessages;

  return (
    <div
      className="box-border flex shrink-0 items-center justify-center overflow-hidden px-4"
      style={{
        height: CHAT_LIST_HEADER_MIN_HEIGHT_PX,
        minHeight: CHAT_LIST_HEADER_MIN_HEIGHT_PX,
      }}
      aria-hidden={!showOlderMessagesHint}
      data-testid="agent-chat-messages-header"
    >
      {showOlderMessagesHint ? (
        <button
          type="button"
          className={cn(
            'rounded-full border border-border/60 bg-background/80 px-3 py-1 text-xs text-muted-foreground shadow-sm',
            canLoadOlder
              ? 'cursor-pointer hover:bg-background hover:text-foreground'
              : 'cursor-default opacity-80',
          )}
          onClick={canLoadOlder ? context.onLoadOlderMessages : undefined}
          disabled={!canLoadOlder}
          aria-busy={context.isLoadingOlderMessages || undefined}
          data-testid="agent-chat-load-older-button"
        >
          {context.isLoadingOlderMessages
            ? context.loadingOlderLabel
            : context.scrollToLoadOlderLabel}
        </button>
      ) : null}
    </div>
  );
}

export function AgentChatMessagesFooter({
  context,
}: AgentChatVirtuosoContextProps) {
  const latestMessage = context.latestMessage;
  const showAnalysisLoader = shouldShowAnalysisLoader(
    latestMessage,
    context.workflowStatus,
  );
  const isDocumentMode = isDocumentMessageLayout(context.messageLayout);
  // A session that is running again has no error to show: any error still held
  // here is the previous turn's, and the busy indicator already speaks (#3549).
  const showSessionError =
    context.workflowStatus !== 'busy' && context.workflowStatus !== 'queued';

  return (
    <div className={cn(isDocumentMode ? 'px-0' : 'px-4')}>
      {showSessionError && context.agentError && (
        <div className="self-start mt-2">
          <ErrorBubble
            error={context.agentError}
            onRetry={context.retryMessage}
            onChangeModel={context.requestOpenModelPicker}
            retryAfterModelChange={context.retryAfterModelChange}
          />
        </div>
      )}

      {showSessionError && context.agentLlmError && (
        <div className="self-start mt-2">
          <ErrorBubble
            error={context.agentLlmError}
            onRetry={context.retryMessage}
            onChangeModel={context.requestOpenModelPicker}
            retryAfterModelChange={context.retryAfterModelChange}
          />
        </div>
      )}

      {showAnalysisLoader && (
        <div className="flex justify-start mb-8 mt-3">
          <div
            className={cn(
              'w-full rounded-lg px-6 py-5',
              isDocumentMode
                ? cn(DOCUMENT_CONTENT_RAIL_CLASS, 'bg-transparent')
                : 'max-w-3xl bg-secondary/30',
            )}
          >
            <div className="flex items-center gap-3 mb-2">
              <div className="w-7 h-7 bg-primary rounded-full flex items-center justify-center animate-pulse">
                <Bot size={16} className="text-primary-foreground" />
              </div>
              <span className="text-xs font-medium">
                {context.sessionAssistantName}
              </span>
            </div>
            <div className="text-sm">
              <AnalysisLoader size="md" />
            </div>
          </div>
        </div>
      )}

      {context.pendingApprovals && context.pendingApprovals.length > 0 && (
        <div
          className={cn(
            'mb-8 mt-3 flex justify-start',
            isDocumentMode ? DOCUMENT_CONTENT_RAIL_CLASS : null,
          )}
        >
          <PendingApprovalWidget
            approvals={context.pendingApprovals}
            executionMode={context.executionMode}
            onRespond={context.respondToToolApproval}
          />
        </div>
      )}

      <div
        aria-hidden="true"
        style={{
          height: `calc(var(--agent-chat-composer-overlap, 64px) + ${CHAT_COMPOSER_CLEARANCE}px)`,
        }}
      />
      <div
        ref={(node) => {
          context.footerEndRef.current = node;
        }}
        aria-hidden="true"
        className="h-px w-full shrink-0"
      />
    </div>
  );
}
