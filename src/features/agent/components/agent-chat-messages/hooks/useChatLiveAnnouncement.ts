import { useEffect, useRef, useState } from 'react';
import type { Message } from '@/models/chat';
import type { SessionWorkflowStatus } from '@/models/agent-ipc';
import { extractTextContent } from '@/lib/message-utils';

/** Spoken text is cut here so one long reply does not flood the reader. */
export const CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS = 160;

export interface ChatLiveAnnouncementLabels {
  /** Spoken form of a finished assistant reply that has text. */
  describeAssistantReply: (text: string) => string;
  /** Spoken form of a finished assistant reply that has no text. */
  describeAssistantReplyEmpty: () => string;
  /** Spoken form of a finished tool call. */
  describeToolResult: (toolName: string) => string;
  /** Spoken form of a finished tool call whose name is unknown. */
  describeToolResultUnnamed: () => string;
  /** Spoken form of a turn that ended without a new message. */
  turnComplete: string;
}

export interface UseChatLiveAnnouncementOptions
  extends ChatLiveAnnouncementLabels {
  sessionId: string | undefined;
  messages: Message[];
  workflowStatus: SessionWorkflowStatus;
}

/** Cuts the spoken text down to one readable line. */
export function summarizeAnnouncementText(text: string): string {
  const collapsed = text.replace(/\s+/g, ' ').trim();
  if (collapsed.length <= CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS) {
    return collapsed;
  }
  return `${collapsed.slice(0, CHAT_LIVE_ANNOUNCEMENT_MAX_CHARS - 1)}…`;
}

/**
 * Tool messages carry `tool_call_id`, not a name; the name lives on the
 * assistant message that requested the call.
 */
function findToolCallName(
  messages: Message[],
  toolMessageIndex: number,
): string | undefined {
  const toolCallId = messages[toolMessageIndex]?.tool_call_id;
  if (!toolCallId) {
    return undefined;
  }
  for (let i = toolMessageIndex - 1; i >= 0; i--) {
    const call = messages[i]?.tool_calls?.find(
      (candidate) => candidate.id === toolCallId,
    );
    if (call) {
      return call.function.name;
    }
  }
  return undefined;
}

/** The last finished message, which is where the next arrival starts from. */
function lastCompletedMessageId(messages: Message[]): string | null {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (!messages[i].isStreaming) {
      return messages[i].id;
    }
  }
  return null;
}

/**
 * Text for the chat stream's screen-reader live region (#3558).
 *
 * Only a *finished* message announces, so streamed tokens never reach the
 * region. Progress is tracked by the last finished message id rather than by
 * a count: loading older pages prepends messages *before* that anchor, so a
 * page of history is never announced as if it just arrived.
 */
export function useChatLiveAnnouncement({
  sessionId,
  messages,
  workflowStatus,
  describeAssistantReply,
  describeAssistantReplyEmpty,
  describeToolResult,
  describeToolResultUnnamed,
  turnComplete,
}: UseChatLiveAnnouncementOptions): string {
  const [announcement, setAnnouncement] = useState('');
  const anchorRef = useRef<{
    sessionId: string | undefined;
    messageId: string | null;
  } | null>(null);
  const previousWorkflowStatusRef =
    useRef<SessionWorkflowStatus>(workflowStatus);

  // Labels are translated strings, so they change identity on every render.
  // Keep them in a ref so the effect below runs on message changes only.
  const labelsRef = useRef<ChatLiveAnnouncementLabels>({
    describeAssistantReply,
    describeAssistantReplyEmpty,
    describeToolResult,
    describeToolResultUnnamed,
    turnComplete,
  });
  labelsRef.current = {
    describeAssistantReply,
    describeAssistantReplyEmpty,
    describeToolResult,
    describeToolResultUnnamed,
    turnComplete,
  };

  useEffect(() => {
    const anchor = anchorRef.current;
    const labels = labelsRef.current;

    if (!anchor || anchor.sessionId !== sessionId) {
      // First look at this session: what is on screen is already seen.
      anchorRef.current = {
        sessionId,
        messageId: lastCompletedMessageId(messages),
      };
      previousWorkflowStatusRef.current = workflowStatus;
      return;
    }

    const anchorIndex = anchor.messageId
      ? messages.findIndex((message) => message.id === anchor.messageId)
      : -1;
    // The anchor is gone (compaction replaced the tail): re-seed silently
    // rather than reading the new history aloud.
    if (anchor.messageId && anchorIndex === -1) {
      anchorRef.current = {
        sessionId,
        messageId: lastCompletedMessageId(messages),
      };
      previousWorkflowStatusRef.current = workflowStatus;
      return;
    }

    const previousWorkflowStatus = previousWorkflowStatusRef.current;
    previousWorkflowStatusRef.current = workflowStatus;
    anchorRef.current = {
      sessionId,
      messageId: lastCompletedMessageId(messages),
    };

    // Walk back through what arrived since the anchor and announce the most
    // recent message that has something to say. An assistant message that
    // only carries tool calls says nothing: its tool result follows.
    for (let i = messages.length - 1; i > anchorIndex; i--) {
      const message = messages[i];
      if (message.isStreaming) {
        continue;
      }
      if (message.role === 'tool') {
        const toolName = findToolCallName(messages, i);
        setAnnouncement(
          toolName
            ? labels.describeToolResult(toolName)
            : labels.describeToolResultUnnamed(),
        );
        return;
      }
      if (message.role !== 'assistant') {
        continue;
      }

      const text = summarizeAnnouncementText(extractTextContent(message));
      if (text) {
        setAnnouncement(labels.describeAssistantReply(text));
        return;
      }
      if (!message.tool_calls?.length) {
        setAnnouncement(labels.describeAssistantReplyEmpty());
        return;
      }
    }

    // A turn can end without a new message (for example on a tool error).
    const wasRunning =
      previousWorkflowStatus === 'busy' || previousWorkflowStatus === 'queued';
    if (wasRunning && workflowStatus === 'idle') {
      setAnnouncement(labels.turnComplete);
    }
  }, [messages, sessionId, workflowStatus]);

  return announcement;
}
