import { useEffect, useRef } from 'react';
import { useAgentChatMessageTail } from '@/context/AgentChatContext';
import type { Message } from '@/models/chat';

interface UseAgentMessageTriggerOptions {
  enabled?: boolean;
  debounceMs?: number;
  messageFilter?: (message: Message) => boolean;
}

/**
 * Agent V2 message trigger hook
 *
 * Similar to Chat V1's useMessageTrigger but for Agent V2 context.
 * Triggers callback when a *new* last-message identity arrives (id change),
 * not on every streaming token rewrite of the same message.
 *
 * Use cases:
 * - Update service contexts when assistant messages arrive
 * - Refresh panel states after tool execution
 * - Trigger side effects on message completion
 */
export function useAgentMessageTrigger(
  callback: () => void | Promise<void>,
  options: UseAgentMessageTriggerOptions = {},
) {
  const { lastMessage } = useAgentChatMessageTail();
  const lastHandledRef = useRef<{ id?: string }>({});
  const timeoutRef = useRef<ReturnType<typeof setTimeout>>();

  useEffect(() => {
    const { enabled = true, debounceMs = 0, messageFilter } = options;

    if (!enabled || !lastMessage) return;

    // Apply message filter if provided
    if (messageFilter && !messageFilter(lastMessage)) {
      return;
    }

    // Prevent duplicate processing
    if (lastHandledRef.current.id === lastMessage.id) {
      return;
    }

    lastHandledRef.current.id = lastMessage.id;

    // Clear existing timeout
    if (timeoutRef.current) {
      clearTimeout(timeoutRef.current);
    }

    // Apply debouncing. No per-effect cleanup here on purpose: `callback`
    // and `options` are usually fresh literals, so this effect re-runs on
    // every render, and clearing the pending timeout in the cleanup dropped
    // the refresh whenever any re-render landed inside the debounce window
    // (turn-end event churn reliably does). The dedup guard above already
    // prevents a second schedule for the same message id, and the scheduling
    // path clears any prior timeout, so the unmount effect below is the only
    // cleanup needed. Without this, e.g. the workspace panel could keep a
    // stale empty file list after a tool wrote a file (ui-snapshot run
    // 50108307758: no "Message-triggered file refresh" on windows/macos).
    timeoutRef.current = setTimeout(() => {
      callback();
    }, debounceMs);
  }, [lastMessage, callback, options]);

  // Cleanup on unmount
  useEffect(() => {
    return () => {
      if (timeoutRef.current) {
        clearTimeout(timeoutRef.current);
      }
    };
  }, []);
}
