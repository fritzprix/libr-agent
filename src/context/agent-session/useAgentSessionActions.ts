import { useCallback, useRef } from 'react';
import { safeInvoke } from '@/lib/backend/core';
import { resetSessionToolOverride as resetSessionToolOverrideCommand } from '@/lib/backend/agent-commands';
import { getMessagesBeforeCursor } from '@/lib/backend/messages';
import { isSessionNotFoundError } from '@/lib/backend/session-errors';
import { getLogger } from '@/lib/logger';
import { toRustMessage } from '@/lib/message-utils';
import type { Message, RustMessage } from '@/models/chat';
import type { AgentResponse, SendUserMessageRequest } from '@/models/agent-ipc';
import type { useAgentSessionState } from './useAgentSessionState';
import type { ExecutionMode, SessionGoneReason } from './types';
import { invalidateOpenSessionView } from './openSessionViewCache';
import {
  isPendingApprovalAutoResolvedByMode,
  resolvedApprovalIdsFromModeChange,
} from './executionModeApprovals';

const logger = getLogger('AgentSessionActions');

function extractDeletedMessageIds(response: AgentResponse): string[] {
  const data = response.data;
  if (!data || typeof data !== 'object' || Array.isArray(data)) {
    return [];
  }
  const deleted = (data as { deletedMessageIds?: unknown }).deletedMessageIds;
  if (!Array.isArray(deleted)) {
    return [];
  }
  return deleted.filter((id): id is string => typeof id === 'string');
}

export function useAgentSessionActionsLogic(
  sessionId: string,
  stateProps: ReturnType<typeof useAgentSessionState>,
  externalActions: {
    acknowledgeSessionAttention: (viewedAt?: Date) => Promise<void>;
    clearPendingApproval: (sessionId: string, toolCallId: string) => void;
    renameSessionInList: (sessionId: string, name: string) => Promise<void>;
    onSessionGone?: (sessionId: string, reason: SessionGoneReason) => void;
  },
) {
  const { state, setters } = stateProps;
  const currentExecutionMode = state.executionMode;
  const pendingApprovalsRef = useRef(state.pendingApprovals);
  pendingApprovalsRef.current = state.pendingApprovals;

  const applyExecutionModeLocally = useCallback(
    (mode: ExecutionMode) => {
      setters.applyExecutionMode(mode);
    },
    [setters],
  );

  const sendMessage = useCallback(
    async (content: string) => {
      if (!state.session) {
        throw new Error('No active session initialized');
      }

      try {
        const messageId = `msg_${Date.now()}`;
        const now = new Date();
        const message: Message = {
          id: messageId,
          sessionId: state.session.id,
          threadId: state.session.id,
          role: 'user',
          content: [{ type: 'text', text: content }],
          createdAt: now,
          updatedAt: now,
        };

        const rustMessage: RustMessage = {
          id: message.id,
          sessionId: message.sessionId,
          role: message.role,
          content: message.content,
          toolCalls: message.tool_calls,
          toolCallId: message.tool_call_id,
          isStreaming: message.isStreaming,
          thinking: message.thinking,
          thinkingSignature: message.thinkingSignature,
          thinkingTime: message.thinkingTime,
          assistantId: message.assistantId,
          attachments: message.attachments,
          toolUse: message.tool_use,
          promptTokens: message.promptTokens,
          createdAt: now.getTime(),
          updatedAt: now.getTime(),
          source: message.source,
          error: message.error,
          metadata: message.metadata,
        };

        const request: SendUserMessageRequest = {
          sessionId: state.session.id,
          message: rustMessage,
        };

        await safeInvoke<AgentResponse>('agent_send_message', { request });
        await externalActions.acknowledgeSessionAttention(now);
      } catch (err) {
        logger.error('Failed to send message', err);
        throw err;
      }
    },
    [externalActions, state.session],
  );

  const stopSession = useCallback(async () => {
    if (!state.session) return;
    try {
      await safeInvoke<AgentResponse>('agent_terminate_workflow', {
        sessionId: state.session.id,
      });
    } catch (err) {
      logger.error('Failed to stop session', err);
    }
  }, [state.session]);

  const loadOlderMessages = useCallback(async () => {
    if (
      !state.session ||
      state.isLoadingOlderMessages ||
      !state.hasOlderMessages ||
      !state.oldestMessageCursor
    ) {
      return;
    }

    try {
      setters.setIsLoadingOlderMessages(true);

      const olderSlice = await getMessagesBeforeCursor(
        state.session.id,
        state.oldestMessageCursor,
        50,
      );

      setters.prependMessages(olderSlice.items);
      setters.setHasOlderMessages(olderSlice.hasMoreBefore);
      setters.setOldestMessageCursor(olderSlice.oldestCursor ?? null);
    } catch (err) {
      logger.error('Failed to load older messages', err);
      throw err;
    } finally {
      setters.setIsLoadingOlderMessages(false);
    }
  }, [
    setters,
    state.hasOlderMessages,
    state.isLoadingOlderMessages,
    state.oldestMessageCursor,
    state.session,
  ]);

  const resumeSession = useCallback(async () => {
    if (!state.session) return;
    try {
      await safeInvoke<AgentResponse>('agent_resume_workflow', {
        sessionId: state.session.id,
      });
      await externalActions.acknowledgeSessionAttention();
    } catch (err) {
      logger.error('Failed to resume session', err);
      if (isSessionNotFoundError(err)) {
        // Terminal: drop the session so Resume/Retry are no longer offered.
        const goneSessionId = state.session.id;
        invalidateOpenSessionView(goneSessionId);
        setters.setSession(null);
        setters.setPendingApprovals([]);
        externalActions.onSessionGone?.(goneSessionId, 'not_found');
      }
      throw err;
    }
  }, [externalActions, setters, state.session]);

  const regenerateLastTurn = useCallback(async () => {
    if (!state.session) return;
    try {
      const response = await safeInvoke<AgentResponse>(
        'agent_regenerate_last_turn',
        {
          sessionId: state.session.id,
        },
      );

      const deletedIds = extractDeletedMessageIds(response);
      if (deletedIds.length > 0) {
        const deletedSet = new Set(deletedIds);
        setters.setMessages((prev) =>
          prev.filter((message) => !deletedSet.has(message.id)),
        );
      }

      await externalActions.acknowledgeSessionAttention();
    } catch (err) {
      logger.error('Failed to regenerate last turn', err);
      throw err;
    }
  }, [externalActions, setters, state.session]);

  /**
   * Edit a user message (#3753): the backend removes the edited message and
   * every later message, then re-runs the agent from the edited message. The
   * returned `deletedMessageIds` are dropped from the local list right away,
   * like `regenerateLastTurn` does.
   */
  const editUserMessage = useCallback(
    async (messageId: string, message: Message) => {
      if (!state.session) {
        throw new Error('No active session initialized');
      }
      try {
        const response = await safeInvoke<AgentResponse>(
          'agent_edit_user_message',
          {
            sessionId: state.session.id,
            messageId,
            message: toRustMessage(message),
          },
        );

        const deletedIds = extractDeletedMessageIds(response);
        if (deletedIds.length > 0) {
          const deletedSet = new Set(deletedIds);
          setters.setMessages((prev) =>
            prev.filter((message) => !deletedSet.has(message.id)),
          );
        }
      } catch (err) {
        logger.error('Failed to edit user message', err);
        throw err;
      }
    },
    [setters, state.session],
  );

  const respondToToolApproval = useCallback(
    async (toolCallId: string, approved: boolean) => {
      if (!state.session) return;
      try {
        await safeInvoke<AgentResponse>('agent_respond_tool_approval', {
          sessionId: state.session.id,
          toolCallId,
          approved,
        });

        setters.setPendingApprovals((prev) =>
          prev.filter((p) => p.toolCallId !== toolCallId),
        );
        externalActions.clearPendingApproval(state.session.id, toolCallId);
        await externalActions.acknowledgeSessionAttention();
      } catch (err) {
        logger.error('Failed to respond to tool approval', err);
        throw err;
      }
    },
    [externalActions, setters, state.session],
  );

  const setExecutionMode = useCallback(
    async (mode: ExecutionMode) => {
      if (mode === currentExecutionMode) {
        return;
      }

      const fallbackResolvedIds = pendingApprovalsRef.current
        .filter((approval) =>
          isPendingApprovalAutoResolvedByMode(mode, approval.approvalKind),
        )
        .map((approval) => approval.toolCallId);

      try {
        const response = await safeInvoke<unknown>('agent_set_execution_mode', {
          sessionId,
          mode,
        });

        applyExecutionModeLocally(mode);
        logger.info(`Execution mode set to ${mode}`);

        const autoResolvedIds = new Set(
          resolvedApprovalIdsFromModeChange(response, fallbackResolvedIds),
        );
        if (autoResolvedIds.size === 0) {
          return;
        }

        // Reconcile from the command result. Event emit is best-effort;
        // widgets must not stay visible if the backend already unblocked
        // the matching tool calls.
        setters.setPendingApprovals((prev) =>
          prev.filter((approval) => !autoResolvedIds.has(approval.toolCallId)),
        );
        const remainingAfterReconcile = pendingApprovalsRef.current.some(
          (approval) => !autoResolvedIds.has(approval.toolCallId),
        );
        if (!remainingAfterReconcile) {
          setters.setWorkflowPhase('using_tools');
        }
        autoResolvedIds.forEach((toolCallId) => {
          externalActions.clearPendingApproval(sessionId, toolCallId);
        });
        await externalActions.acknowledgeSessionAttention();
      } catch (err) {
        logger.error('Failed to set execution mode on backend', err);
      }
    },
    [
      applyExecutionModeLocally,
      currentExecutionMode,
      externalActions,
      sessionId,
      setters,
    ],
  );

  const updateSessionConfig = useCallback(
    (model: string, provider: string) => {
      setters.setSession((prev) =>
        prev ? { ...prev, model, provider } : null,
      );
    },
    [setters],
  );

  /**
   * Clear this session's tool override so it falls back to the assistant's
   * tools (#3522). The backend rejects the call while the session is busy,
   * so the error propagates to the caller for a toast.
   */
  const resetSessionToolOverride = useCallback(async () => {
    if (!state.session) {
      throw new Error('No active session initialized');
    }

    await resetSessionToolOverrideCommand(state.session.id);

    // The backend also emits `resourceUpdated`, but clearing locally makes the
    // badge and the SWR tools key flip as soon as the command resolves.
    setters.setSession((prev) =>
      prev
        ? { ...prev, toolConfigOverride: null, toolOverrideActive: false }
        : prev,
    );
  }, [setters, state.session]);

  const renameSession = useCallback(
    async (name: string) => {
      if (!state.session) {
        throw new Error('No active session initialized');
      }

      const normalizedName = name.trim();
      if (!normalizedName) {
        throw new Error('Session title cannot be empty');
      }

      const previousName = state.session.name;
      if (previousName === normalizedName) {
        return;
      }

      setters.setSession((prev) =>
        prev ? { ...prev, name: normalizedName } : prev,
      );

      try {
        await externalActions.renameSessionInList(
          state.session.id,
          normalizedName,
        );
      } catch (err) {
        setters.setSession((prev) =>
          prev ? { ...prev, name: previousName } : prev,
        );
        logger.error('Failed to rename session', err);
        throw err;
      }
    },
    [externalActions, setters, state.session],
  );

  return {
    sendMessage,
    stopSession,
    loadOlderMessages,
    resumeSession,
    regenerateLastTurn,
    editUserMessage,
    respondToToolApproval,
    setExecutionMode,
    updateSessionConfig,
    renameSession,
    resetSessionToolOverride,
  };
}
