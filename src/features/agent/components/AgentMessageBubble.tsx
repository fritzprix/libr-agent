import { memo, useMemo, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Badge } from '@/components/ui/badge';
import { cn } from '@/lib/utils';
import type { Message, ToolCall } from '@/models/chat';
import type { MCPContent } from '@/lib/mcp';
import type { MessageLayoutStyle } from '@/lib/services/settings-service';
import { Paperclip, FileText, AlertTriangle, ChevronDown } from 'lucide-react';
import { AgentMessageRenderer } from './AgentMessageRenderer';
import { MessageActionBar } from './MessageActionBar';
import { computeDisplayContent } from '@/features/agent/lib/chat-utils';
import {
  DOCUMENT_CONTENT_RAIL_CLASS,
  DOCUMENT_FOOTER_REVEAL_CLASS,
  isDocumentMessageLayout,
} from '@/features/agent/lib/message-layout';
import { getFallbackNoticeMetadata } from '@/context/agent-session/fallback-notice';
import { formatMessageTime } from '@/lib/date-utils';

interface AgentMessageBubbleProps {
  message: Message;
  assistantName?: string;
  toolResultsMap?: Map<string, Message>;
  groupedToolCalls?: ToolCall[];
  groupedMessages?: Message[];
  followChatScroll?: boolean;
  /**
   * When true, this bubble represents a group of failed tool results.
   * Render it like normal tool output, but with subtle warning/error semantics
   * (iconography/colors) for clear visual distinction.
   */
  toolErrorGroup?: boolean;
  /** Chat transcript layout; defaults to document stream. */
  messageLayout?: MessageLayoutStyle;
  /** Tool display detail level; passed down from parent to avoid context subscription. */
  toolDetailLevel?: 'simple' | 'developer';
  /** Show regenerate on this bubble's action bar (latest idle assistant turn). */
  canRegenerate?: boolean;
  onRegenerate?: () => void | Promise<void>;
  /**
   * Fork handler passed through to the message action bar (#3638). The fork
   * point is computed here, or supplied explicitly via `forkPointMessageId`:
   * the last message of a tool group so the fork includes the tool results;
   * for a normal message, the message itself.
   */
  onFork?: (messageId: string) => void | Promise<void>;
  /**
   * Explicit fork point id from the parent (#3638). Real `tool_group` groups
   * keep only the assistant message in `groupedMessages`; the consumed tool
   * result ids live in `coveredMessageIds`, so the parent passes the last
   * covered id to keep the tool chain in the fork. Overrides the local
   * fallback computation when provided.
   */
  forkPointMessageId?: string;
}

interface ChannelBubbleMetadata {
  serverName?: string;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null;
}

function getChannelBubbleMetadata(
  metadata: Message['metadata'],
): ChannelBubbleMetadata | null {
  if (!isRecord(metadata) || !isRecord(metadata.channel)) {
    return null;
  }

  const { serverName } = metadata.channel;
  return {
    serverName: typeof serverName === 'string' ? serverName : undefined,
  };
}

function AgentMessageBubbleImpl({
  message: msg,
  assistantName,
  toolResultsMap,
  groupedToolCalls,
  groupedMessages,
  followChatScroll = true,
  toolErrorGroup = false,
  messageLayout = 'document',
  toolDetailLevel = 'simple',
  canRegenerate = false,
  onRegenerate,
  onFork,
  forkPointMessageId,
}: AgentMessageBubbleProps) {
  const { t, i18n } = useTranslation();
  const isSimpleMode = toolDetailLevel === 'simple';
  // Tracks explicit user expansion override; defaults to following live isSimpleMode changes.
  const [userToggledError, setUserToggledError] = useState<boolean | null>(
    null,
  );
  const isToolErrorExpanded = userToggledError ?? !isSimpleMode;
  const isDocumentMode = isDocumentMessageLayout(messageLayout);

  // Construct display content:
  // If groupedMessages is present (new logic), we interleave content from all messages.
  // If only groupedToolCalls is present (legacy/fallback), we use the old logic.
  const displayContent: MCPContent[] | undefined = useMemo(() => {
    return computeDisplayContent(msg, groupedMessages, groupedToolCalls);
  }, [groupedMessages, groupedToolCalls, msg]);

  // #3638: fork point — the parent passes the last covered message id for
  // tool groups (the last tool result), because a real `tool_group` keeps
  // only the assistant message in `groupedMessages`. Otherwise the last
  // message of the group, or the message itself.
  const resolvedForkPointMessageId =
    forkPointMessageId ??
    (groupedMessages && groupedMessages.length > 0
      ? groupedMessages[groupedMessages.length - 1].id
      : msg.id);

  const hasUIResource = useMemo(() => {
    const contents = displayContent || msg.content || [];
    return contents.some(
      (item) =>
        'type' in item && (item as { type: string }).type === 'resource',
    );
  }, [displayContent, msg.content]);

  const channelMetadata = useMemo(
    () => getChannelBubbleMetadata(msg.metadata),
    [msg.metadata],
  );

  // Set when a completion fell back to the fallback model (#2961).
  const fallbackNotice = useMemo(
    () => getFallbackNoticeMetadata(msg.metadata),
    [msg.metadata],
  );

  const isChannelMessage = msg.source === 'channel' || channelMetadata !== null;
  const isStandardUserMessage = msg.role === 'user' && !isChannelMessage;

  return (
    <div
      className={cn(
        // Document mode: spacing-only separation (no hairline stripe on every turn).
        isDocumentMode ? 'px-0 py-4' : 'px-4 py-2',
      )}
    >
      <div
        className={cn(
          'flex',
          isDocumentMode || !isStandardUserMessage
            ? 'w-full justify-start'
            : 'justify-end',
        )}
      >
        <div
          className={cn(
            'group/message relative flex min-w-0 flex-col',
            isDocumentMode
              ? cn(
                  DOCUMENT_CONTENT_RAIL_CLASS,
                  // Keep column width locked so streaming only grows vertically.
                  isChannelMessage
                    ? 'rounded-md border border-amber-500/30 bg-amber-500/10 px-4 py-2.5 text-secondary-foreground'
                    : isStandardUserMessage
                      ? 'border-l-2 border-primary bg-muted/15 px-4 py-2.5 text-foreground'
                      : toolErrorGroup
                        ? 'border-l-4 border-l-muted-foreground/30 bg-muted/50 px-4 py-2.5 text-secondary-foreground'
                        : 'bg-transparent px-0 py-1 text-secondary-foreground',
                  // Tighter code chrome: avoid bubble padding stacking on pre blocks.
                  '[&_pre]:my-2 [&_pre]:p-2',
                )
              : cn(
                  // Assistant / channel / tool groups: lock width from first paint so
                  // streaming only grows vertically (no horizontal re-wrap jitter).
                  // User bubbles stay content-sized with a small floor for short replies.
                  hasUIResource
                    ? 'w-full max-w-full rounded-lg p-3'
                    : isStandardUserMessage
                      ? 'min-w-[64px] max-w-[85%] rounded-2xl rounded-tr-md px-4 py-2.5 md:max-w-2xl'
                      : 'w-full max-w-3xl rounded-lg p-3',
                  isChannelMessage
                    ? 'border border-amber-500/30 bg-amber-500/10 text-secondary-foreground'
                    : msg.role === 'user'
                      ? 'bg-primary text-primary-foreground'
                      : toolErrorGroup
                        ? 'border border-muted-foreground/30 border-l-4 border-l-muted-foreground/30 bg-muted/50 text-secondary-foreground'
                        : 'bg-secondary text-secondary-foreground',
                ),
            // Add custom utility to ensure links inside are visible
            isStandardUserMessage && !isDocumentMode
              ? '[&_a]:text-primary-foreground [&_.markdown-inline-code]:bg-primary-foreground/15 [&_.markdown-inline-code]:text-primary-foreground [&_.markdown-inline-code]:border-primary-foreground/25'
              : '[&_a]:text-primary',
          )}
        >
          {toolErrorGroup ? (
            <button
              type="button"
              aria-expanded={isToolErrorExpanded}
              onClick={() =>
                setUserToggledError((prev) => !(prev ?? !isSimpleMode))
              }
              className={cn(
                'w-full flex items-center justify-between gap-2 text-left select-none text-xs font-semibold text-muted-foreground transition-opacity hover:opacity-80 focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-ring rounded',
                isToolErrorExpanded ? 'mb-2' : '',
              )}
            >
              <div className="flex items-center gap-1.5 min-w-0">
                <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                <span className="truncate">
                  {t('agent.bubble.toolError', 'Tool call did not finish')}
                </span>
                {groupedMessages && groupedMessages.length > 1 ? (
                  <span className="opacity-80 font-normal">
                    ({groupedMessages.length})
                  </span>
                ) : null}
              </div>
              <ChevronDown
                className={cn(
                  'h-3.5 w-3.5 shrink-0 transition-transform duration-200',
                  isToolErrorExpanded && 'rotate-180',
                )}
              />
            </button>
          ) : (
            <div className="mb-1 flex flex-wrap items-center gap-2 text-xs font-semibold opacity-80">
              {isChannelMessage ? (
                <>
                  <span>{t('agent.bubble.notification')}</span>
                  <Badge
                    variant="outline"
                    className="border-amber-500/40 bg-amber-500/10 text-amber-700 dark:text-amber-300"
                  >
                    {t('agent.bubble.channel')}
                  </Badge>
                  {channelMetadata?.serverName ? (
                    <Badge variant="secondary" className="bg-background/70">
                      {channelMetadata.serverName}
                    </Badge>
                  ) : null}
                </>
              ) : (
                <>
                  {fallbackNotice
                    ? t('agent.bubble.fallbackNoticeLabel', 'Model fallback')
                    : msg.role === 'assistant'
                      ? assistantName || t('agent.bubble.assistant')
                      : msg.role === 'user'
                        ? t('agent.bubble.you')
                        : msg.role === 'system'
                          ? t('agent.bubble.system')
                          : msg.role === 'tool'
                            ? t('agent.bubble.tool')
                            : null}
                </>
              )}
            </div>
          )}
          {(!toolErrorGroup || isToolErrorExpanded) && (
            <div className="whitespace-pre-wrap min-w-0 font-sans">
              {/* File Attachments Display */}
              {msg.attachments && msg.attachments.length > 0 && (
                <div className="mb-3 p-3 bg-background/10 rounded-lg border border-current/10">
                  <div className="text-sm mb-2 font-medium flex items-center gap-2 opacity-90">
                    <Paperclip className="w-4 h-4" />
                    <span>
                      {t('agent.bubble.filesAttached', {
                        count: msg.attachments.length,
                      })}
                    </span>
                  </div>
                  <ul
                    className="space-y-2"
                    aria-label={t('agent.bubble.attachedFilesAria')}
                  >
                    {msg.attachments.map((attachment) => (
                      <li
                        key={
                          attachment.contentId ||
                          attachment.workspacePath ||
                          attachment.filename ||
                          attachment.pendingId
                        }
                        className="flex items-center justify-between p-2 bg-background/20 rounded border border-current/10"
                      >
                        <div className="flex items-center gap-2 min-w-0 flex-1">
                          <FileText className="w-3 h-3 opacity-70 flex-shrink-0" />
                          <span className="text-xs font-medium truncate">
                            {attachment.filename}
                          </span>
                          <span className="text-xs opacity-60 whitespace-nowrap">
                            ({Math.round(attachment.size / 1024)}KB)
                          </span>
                        </div>
                        {attachment.lineCount && attachment.lineCount > 0 ? (
                          <div className="text-xs opacity-50 whitespace-nowrap ml-2">
                            {t('agent.bubble.lines', {
                              count: attachment.lineCount,
                            })}
                          </div>
                        ) : null}
                      </li>
                    ))}
                  </ul>
                </div>
              )}

              {fallbackNotice ? (
                <div
                  data-testid="llm-fallback-notice"
                  className="rounded-md border border-muted-foreground/30 bg-muted/50 px-3 py-2 text-sm text-secondary-foreground"
                >
                  <div className="flex items-start gap-1.5">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0 mt-0.5 text-muted-foreground" />
                    <span>
                      {typeof fallbackNotice.statusCode === 'number'
                        ? t('agent.bubble.fallbackNotice', {
                            status: fallbackNotice.statusCode,
                            model: fallbackNotice.fallbackModel,
                            defaultValue:
                              'The server rejected the request (HTTP {{status}}). Retrying with fallback model {{model}}.',
                          })
                        : t('agent.bubble.fallbackNoticeNoStatus', {
                            model: fallbackNotice.fallbackModel,
                            defaultValue:
                              'The primary model failed. Retrying with fallback model {{model}}.',
                          })}
                    </span>
                  </div>
                  <details className="mt-1.5">
                    <summary className="cursor-pointer select-none text-xs opacity-70 hover:opacity-100">
                      {t(
                        'agent.bubble.fallbackNoticeDetails',
                        'Show server error',
                      )}
                    </summary>
                    <pre className="mt-1 max-h-48 overflow-auto whitespace-pre-wrap break-all rounded bg-background/40 p-2 text-xs">
                      {fallbackNotice.errorMessage}
                    </pre>
                  </details>
                </div>
              ) : (displayContent && displayContent.length > 0) ||
                (msg.content && msg.content.length > 0) ||
                msg.thinking ||
                msg.isStreaming ? (
                <>
                  {/* Unified Rendering: AgentMessageRenderer handles all content types including thinking and tools */}
                  <AgentMessageRenderer
                    content={displayContent || msg.content}
                    message={msg}
                    toolResultsMap={toolResultsMap}
                    followChatScroll={followChatScroll}
                  />
                </>
              ) : (
                <span className="text-muted-foreground italic">
                  {t('agent.bubble.noContent')}
                </span>
              )}
            </div>
          )}
          {(!toolErrorGroup || isToolErrorExpanded) &&
          !msg.isStreaming &&
          ((displayContent && displayContent.length > 0) ||
            (msg.content && msg.content.length > 0) ||
            msg.thinking ||
            (msg.tool_calls && msg.tool_calls.length > 0) ||
            (msg.attachments && msg.attachments.length > 0)) ? (
            isDocumentMode ? (
              <div
                data-testid={
                  isStandardUserMessage
                    ? 'message-footer-user'
                    : 'message-footer'
                }
                // Programmatically focusable so the E2E runner can reveal the
                // footer through the focus-within half of the reveal rule
                // without firing any handler (#3466 G1.1, owner decision).
                tabIndex={-1}
                className={cn(
                  'mt-2 flex items-center justify-between gap-2',
                  // Touch / coarse pointers: always visible.
                  // Fine hover devices: reveal actions and timestamp
                  // together on hover or keyboard focus (#3463).
                  DOCUMENT_FOOTER_REVEAL_CLASS,
                )}
              >
                <MessageActionBar
                  message={msg}
                  displayContent={displayContent}
                  toolResultsMap={toolResultsMap}
                  tone="assistant"
                  canEdit={isStandardUserMessage}
                  canRegenerate={canRegenerate && !isStandardUserMessage}
                  onRegenerate={onRegenerate}
                  forkPointMessageId={resolvedForkPointMessageId}
                  onFork={onFork}
                />
                {msg.createdAt ? (
                  <span
                    data-testid="message-timestamp"
                    className="text-[10px] select-none text-muted-foreground/80 opacity-70"
                  >
                    {formatMessageTime(
                      msg.createdAt,
                      new Date(),
                      i18n.language,
                    )}
                  </span>
                ) : null}
              </div>
            ) : (
              <div
                data-testid={
                  isStandardUserMessage
                    ? 'message-footer-user'
                    : 'message-footer'
                }
                className={cn(
                  'mt-2 flex items-center justify-between gap-1 border-t pt-2',
                  isStandardUserMessage
                    ? 'border-primary-foreground/20'
                    : 'border-border/60',
                )}
              >
                <MessageActionBar
                  message={msg}
                  displayContent={displayContent}
                  toolResultsMap={toolResultsMap}
                  tone={isStandardUserMessage ? 'user' : 'assistant'}
                  canEdit={isStandardUserMessage}
                  canRegenerate={canRegenerate && !isStandardUserMessage}
                  onRegenerate={onRegenerate}
                  forkPointMessageId={resolvedForkPointMessageId}
                  onFork={onFork}
                />
                {msg.createdAt && (
                  <span
                    data-testid="message-timestamp"
                    className={cn(
                      'text-[10px] select-none opacity-70',
                      isStandardUserMessage
                        ? 'text-primary-foreground/80'
                        : 'text-muted-foreground/80',
                    )}
                  >
                    {formatMessageTime(
                      msg.createdAt,
                      new Date(),
                      i18n.language,
                    )}
                  </span>
                )}
              </div>
            )
          ) : null}
          {(!toolErrorGroup || isToolErrorExpanded) &&
            msg.createdAt &&
            msg.isStreaming && (
              <div
                className={cn(
                  'self-end',
                  // Same reveal as the completed document footer (#3463):
                  // the timestamp must not float alone on fine-pointer
                  // devices while streaming; touch stays always visible.
                  isDocumentMode && DOCUMENT_FOOTER_REVEAL_CLASS,
                )}
              >
                <div
                  data-testid="message-timestamp"
                  className={cn(
                    'mt-1 select-none text-[10px] opacity-70',
                    isStandardUserMessage && !isDocumentMode
                      ? 'text-primary-foreground/80'
                      : 'text-muted-foreground/80',
                  )}
                >
                  {formatMessageTime(msg.createdAt, new Date(), i18n.language)}
                </div>
              </div>
            )}
        </div>
      </div>
    </div>
  );
}

const arePropsEqual = (
  prev: AgentMessageBubbleProps,
  next: AgentMessageBubbleProps,
) => {
  if (
    prev.message !== next.message ||
    prev.assistantName !== next.assistantName ||
    prev.followChatScroll !== next.followChatScroll ||
    prev.toolErrorGroup !== next.toolErrorGroup ||
    prev.messageLayout !== next.messageLayout ||
    prev.toolDetailLevel !== next.toolDetailLevel ||
    prev.groupedMessages !== next.groupedMessages ||
    prev.groupedToolCalls !== next.groupedToolCalls ||
    prev.canRegenerate !== next.canRegenerate ||
    prev.onRegenerate !== next.onRegenerate
  ) {
    return false;
  }

  // If toolResultsMap reference is unchanged, no need to dig deeper.
  if (prev.toolResultsMap === next.toolResultsMap) {
    return true;
  }

  // Collect all tool call IDs that this bubble may actually render results for:
  // - Direct tool calls passed via groupedToolCalls
  // - Tool calls embedded in groupedMessages (used when groupedMessages is the source of truth)
  const relevantIds: string[] = [];

  if (next.groupedToolCalls) {
    for (const call of next.groupedToolCalls) {
      relevantIds.push(call.id);
    }
  }

  if (next.groupedMessages) {
    for (const message of next.groupedMessages) {
      if (message.tool_calls) {
        for (const call of message.tool_calls) {
          relevantIds.push(call.id);
        }
      }
    }
  }

  // If this bubble has no tool calls at all, it does not depend on toolResultsMap.
  // Skip the re-render (e.g. tool_error_group bubbles that receive no toolResultsMap).
  if (relevantIds.length === 0) {
    return true;
  }

  // Re-render only if a result that THIS bubble renders has actually changed.
  const idUsageCount = new Map<string, number>();
  for (const id of relevantIds) {
    const count = idUsageCount.get(id) || 0;
    idUsageCount.set(id, count + 1);

    const key = count === 0 ? id : `${id}_dup${count}`;

    if (prev.toolResultsMap?.get(key) !== next.toolResultsMap?.get(key)) {
      return false;
    }
  }

  return true;
};

// Memoized to prevent unnecessary re-renders of chat bubbles when unrelated state changes (e.g. streaming, scrolling)
export const AgentMessageBubble = memo(AgentMessageBubbleImpl, arePropsEqual);
