import { safeInvoke } from '@/lib/backend/core';
import {
  cancelAgentPendingPrompt,
  getAgentPendingQueue,
  setAgentPendingPromptTier,
} from '@/lib/backend/agent-commands';
import React, {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { listen } from '@tauri-apps/api/event';

import {
  useAgentSessionActions,
  useAgentSessionState,
} from '@/context/AgentSessionContext';
import type {
  AgentEventPayload,
  LlmRetryState,
} from '@/context/agent-session/types';
import type {
  AgentResponse,
  CancelWorkflowResult,
  InjectMessagesRequest,
  SessionWorkflowStatus,
} from '@/models/agent-ipc';
import type {
  Message,
  MessageError,
  PendingQueueItem,
  PendingQueueItemWire,
  PendingQueueTier,
  RustMessage,
} from '@/models/chat';
import { rustMessageToMessage } from '@/models/chat';
import type { ServiceContext } from '@/models/service-context';
import { isValidMessage } from '@/models/validation';
import { isAssistantStreamingMessageSuperseded } from '@/lib/message-streaming-supersession';
import { summarizeMessageForLog, toRustMessage } from '@/lib/message-utils';
import { isInactiveWorkflowStatus } from '@/context/agent-session/workflow-inactive-cleanup';
import { useDebounce } from 'react-use';
import { getLogger } from '../lib/logger';
import { useLLMService, useStreamingMessage } from './LLMServiceContext';

const logger = getLogger('AgentChatContext');

/**
 * ⚡ Bolt: Optimized helper to find the last persisted assistant message without O(N) array clone and reverse
 */
const findLastPersistedAssistantMessage = (
  messages: Message[],
): Message | undefined => {
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === 'assistant' && !messages[i].isStreaming) {
      return messages[i];
    }
  }
  return undefined;
};

export { isAssistantStreamingMessageSuperseded } from '@/lib/message-streaming-supersession';
export type { SessionWorkflowStatus } from '@/models/agent-ipc';

// --- STATE CONTEXT (low churn: excludes streaming messages) ---
interface AgentChatStateContextValue {
  isSessionLoading: boolean;
  isProxyReady: boolean;
  /** Waiting prompts (tiered claim order) shown above the input — not in the message list (#3804). */
  pendingQueue: PendingQueueItem[];
  error: MessageError | null;
  llmError: MessageError | null;
  /** #3397: true when the model changed while an error was showing. */
  retryAfterModelChange: boolean;
  /** #3398: the automatic-retry notice while a failed call retries itself. */
  llmRetry: LlmRetryState | null;
  workflowStatus: SessionWorkflowStatus;
  serviceContexts: Record<string, ServiceContext>;
  /**
   * Incremented by `requestOpenModelPicker` from the actions context. The
   * status-bar model picker opens its list when this value changes above 0.
   */
  modelPickerOpenRequest: number;

  /**
   * Incremented by `prefillComposer` from the actions context (#3578). The
   * composer replaces its text and focuses when `seq` advances.
   * `editingMessageId` (#3753) names the user message being edited and rerun;
   * `null` means no message is being edited.
   */
  composerPrefill: {
    seq: number;
    text: string;
    editingMessageId: string | null;
  } | null;
}

const AgentChatStateContext = createContext<
  AgentChatStateContextValue | undefined
>(undefined);

// --- MESSAGES CONTEXT (high churn during token streaming) ---
interface AgentChatMessagesContextValue {
  messages: Message[];
}

const AgentChatMessagesContext = createContext<
  AgentChatMessagesContextValue | undefined
>(undefined);

/**
 * Low-churn tail of the message list — updates only when the last message
 * *identity* (id) changes, not on every streaming token rewrite.
 * Used by side-effect triggers (planning/workspace/process refresh).
 */
interface AgentChatMessageTailContextValue {
  lastMessage: Message | undefined;
}

const AgentChatMessageTailContext = createContext<
  AgentChatMessageTailContextValue | undefined
>(undefined);

// --- ACTIONS CONTEXT ---
interface AgentChatActionsContextValue {
  /**
   * Submit a user message to the agent workflow
   * Delegates to Rust backend for orchestration
   */
  submit: (message: Message) => Promise<void>;

  /**
   * Cancel the current workflow
   */
  cancel: () => Promise<CancelWorkflowResult | undefined>;

  /**
   * Cancel a single waiting prompt without aborting the active turn.
   */
  cancelPendingPrompt: (messageId: string) => Promise<void>;

  /**
   * Change the waiting tier of a queued prompt (#3804): `immediate` claims
   * it at the start of the next LLM turn, `idle` defers it until the current
   * workflow finishes. Rethrows on backend failure so the caller can toast.
   */
  setPendingPromptTier: (
    messageId: string,
    tier: PendingQueueTier,
  ) => Promise<void>;

  /**
   * Retry the last failed message
   */
  retryMessage: () => Promise<void>;

  /**
   * Discard the last completed assistant turn and regenerate (idle only).
   */
  regenerateLastTurn: () => Promise<void>;

  /**
   * Manually update service contexts from backend
   */
  updateServiceContexts: () => Promise<void>;

  /**
   * Inject messages into the session for starting/continuing agent conversation turns.
   * - Idle: starts an LLM workflow immediately.
   * - Busy: enqueues user prompts into the FIFO pending queue for processing in the next turn.
   *
   * Prefer `submit()` for user turns. UI tool pairs must use `appendToolMessages`
   * (+ optional submit) via `recordUiToolInvocation` / `uiToolInjectionPolicy`
   * — never inject tool pairs here.
   */
  injectMessages: (messages: Message[]) => Promise<void>;

  /**
   * Directly record UI-triggered tool execution messages (e.g. DnD import) into session history.
   * - Safe recording only: NEVER triggers an LLM workflow.
   * - Bypasses the pending queue: immediately persists to cache & DB, emitting MessageAdded events.
   * - Use this when recording UI actions to prevent spinning loaders and pending queue pollution.
   * - See `UI_TOOL_HISTORY_ONLY` in `uiToolInjectionPolicy` for tools that stay history-only.
   */
  appendToolMessages: (messages: Message[]) => Promise<void>;

  /**
   * Resume a paused workflow
   */
  resume: () => Promise<void>;

  /**
   * Ask the session model picker (status bar) to open its list. Each call
   * increments `modelPickerOpenRequest` in the state context.
   */
  requestOpenModelPicker: () => void;

  /**
   * Put `text` into the composer for edit-and-resend (#3578). Each call
   * increments `composerPrefill` in the state context. `editingMessageId`
   * (#3753) starts a full edit-and-rerun of that user message instead of a
   * plain prefill.
   */
  prefillComposer: (text: string, editingMessageId?: string | null) => void;

  /**
   * #3753: leave message edit mode without sending (Cancel button / Escape).
   */
  exitMessageEdit: () => void;

  /**
   * #3753: edit a user message — the backend removes the edited message and
   * every later message, then reruns the agent from the edited message.
   * Idle only; throws on failure.
   */
  editUserMessage: (messageId: string, message: Message) => Promise<void>;
}

const AgentChatActionsContext = createContext<
  AgentChatActionsContextValue | undefined
>(undefined);

interface AgentChatProviderProps {
  children: React.ReactNode;
}

function mapPendingQueue(items: PendingQueueItemWire[]): PendingQueueItem[] {
  return items.map((item) => ({
    message: rustMessageToMessage(item.message),
    tier: item.tier,
  }));
}

/**
 * AgentChatProvider
 *
 * Simply delegates state from AgentSessionContext and actions to Rust backend.
 * Now purely reactive, with all message/status state residing in AgentSessionContext.
 */
export function AgentChatProvider({ children }: AgentChatProviderProps) {
  const {
    session,
    messages: sessionMessages,
    isSessionLoading,
    isProxyReady,
    workflowStatus,
    error,
    llmError,
    retryAfterModelChange,
    llmRetry,
  } = useAgentSessionState();

  const { setError, resumeSession, regenerateLastTurn, editUserMessage } =
    useAgentSessionActions();

  const { clearStreamingMessage } = useLLMService();

  const [serviceContexts, setServiceContexts] = useState<
    Record<string, ServiceContext>
  >({});

  const [pendingQueue, setPendingQueue] = useState<PendingQueueItem[]>([]);
  const [modelPickerOpenRequest, setModelPickerOpenRequest] = useState(0);
  const [composerPrefill, setComposerPrefill] = useState<{
    seq: number;
    text: string;
    editingMessageId: string | null;
  } | null>(null);
  const [prevSessionId, setPrevSessionId] = useState<string | null>(
    session?.id ?? null,
  );
  const activeSessionIdRef = useRef<string | null>(session?.id ?? null);

  const nextSessionId = session?.id ?? null;

  if (nextSessionId !== prevSessionId) {
    setPrevSessionId(nextSessionId);
    setPendingQueue([]);
    setServiceContexts({});
    // #3753: edit state belongs to one session; never leak it across.
    setComposerPrefill(null);
    activeSessionIdRef.current = nextSessionId;
  }

  useEffect(() => {
    activeSessionIdRef.current = nextSessionId;
  }, [nextSessionId]);

  const loadPendingQueue = useCallback(async (sessionId: string) => {
    try {
      const items = await getAgentPendingQueue(sessionId);
      if (activeSessionIdRef.current !== sessionId) {
        return;
      }
      setPendingQueue(mapPendingQueue(items));
    } catch (err) {
      logger.error('Failed to load pending queue', err);
    }
  }, []);

  useEffect(() => {
    if (!session?.id) {
      setPendingQueue([]);
      return;
    }
    void loadPendingQueue(session.id);
  }, [session?.id, loadPendingQueue]);

  const updateServiceContexts = useCallback(async () => {
    const sessionId = session?.id;
    if (!sessionId) return;

    try {
      const contexts = await safeInvoke<Record<string, ServiceContext>>(
        'agent_get_service_contexts',
        { sessionId },
      );
      if (activeSessionIdRef.current !== sessionId) {
        return;
      }
      setServiceContexts(contexts);
      logger.info('Service contexts updated', {
        contexts,
      });
    } catch (error) {
      logger.error('Failed to update service contexts', error);
    }
  }, [session?.id]);

  useEffect(() => {
    if (session?.id) {
      updateServiceContexts();
    } else {
      setServiceContexts({});
    }
  }, [session?.id, updateServiceContexts]);

  useEffect(() => {
    const sessionId = session?.id;
    if (!sessionId) {
      return;
    }

    let unlisten: (() => void) | undefined;
    let isMounted = true;

    void listen<AgentEventPayload>('agent:event', (event) => {
      if (!isMounted) return;

      const payload = event.payload;
      if (payload.type === 'pendingQueueUpdated') {
        if (payload.sessionId !== sessionId) {
          return;
        }
        setPendingQueue(mapPendingQueue(payload.messages));
        return;
      }

      if (payload.type !== 'resourceUpdated' || payload.action !== 'clear') {
        return;
      }
      if (payload.resourceId !== sessionId) {
        return;
      }

      if (payload.resourceType === 'session') {
        setServiceContexts({});
        setPendingQueue([]);
        void updateServiceContexts().catch((err: unknown) =>
          logger.error(
            'Failed to refresh service contexts after session clear',
            err,
          ),
        );
        return;
      }

      if (payload.resourceType === 'planning') {
        void updateServiceContexts().catch((err: unknown) =>
          logger.error(
            'Failed to refresh service contexts after planning clear',
            err,
          ),
        );
      }
    }).then((fn) => {
      if (isMounted) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      isMounted = false;
      if (unlisten) unlisten();
    };
  }, [session?.id, updateServiceContexts]);

  useDebounce(
    () => {
      if (sessionMessages.length > 0) {
        const lastMsg = sessionMessages[sessionMessages.length - 1];
        if (lastMsg.role === 'assistant') {
          updateServiceContexts().catch((err) =>
            logger.error(
              'Failed to update service contexts on message change',
              err,
            ),
          );
        }
      }
    },
    500,
    [sessionMessages, updateServiceContexts],
  );

  const currentStreamingMessage = useStreamingMessage(session?.id);

  useEffect(() => {
    if (!session?.id || !isValidMessage(currentStreamingMessage)) {
      return;
    }

    const lastPersistedAssistantMessage =
      findLastPersistedAssistantMessage(sessionMessages);

    if (!lastPersistedAssistantMessage) {
      return;
    }

    if (
      isAssistantStreamingMessageSuperseded(
        currentStreamingMessage,
        lastPersistedAssistantMessage,
      )
    ) {
      logger.info('Clearing superseded streaming assistant message', {
        sessionId: session.id,
        streaming: summarizeMessageForLog(currentStreamingMessage),
        persisted: summarizeMessageForLog(lastPersistedAssistantMessage),
      });
      clearStreamingMessage(session.id);
    }
  }, [
    clearStreamingMessage,
    currentStreamingMessage,
    session?.id,
    sessionMessages,
  ]);

  const displayMessages = useMemo(() => {
    if (!session?.id) return [];

    const displayed = [...sessionMessages];
    const displayedIds = new Set(displayed.map((message) => message.id));
    const lastPersistedAssistantMessage =
      findLastPersistedAssistantMessage(sessionMessages);

    if (
      !isInactiveWorkflowStatus(workflowStatus) &&
      isValidMessage(currentStreamingMessage)
    ) {
      const isSupersededByPersistedAssistant =
        !!lastPersistedAssistantMessage &&
        isAssistantStreamingMessageSuperseded(
          currentStreamingMessage,
          lastPersistedAssistantMessage,
        );

      if (
        !displayedIds.has(currentStreamingMessage.id) &&
        !isSupersededByPersistedAssistant
      ) {
        displayed.push(currentStreamingMessage);
      }
    }

    return displayed;
  }, [sessionMessages, currentStreamingMessage, session?.id, workflowStatus]);

  const injectMessages = useCallback(
    async (messages: Message[]) => {
      if (!session?.id) {
        logger.error('Cannot inject messages: no active session');
        return;
      }

      logger.info('Injecting messages', {
        sessionId: session.id,
        count: messages.length,
        status: workflowStatus,
      });

      try {
        const messagesForRust: RustMessage[] = messages.map(toRustMessage);

        const request: InjectMessagesRequest = {
          sessionId: session.id,
          messages: messagesForRust,
        };

        await safeInvoke<AgentResponse>('agent_inject_messages', { request });
      } catch (err) {
        logger.error('Failed to inject messages', err);
        const errorMessage = err instanceof Error ? err.message : String(err);
        setError(errorMessage);
        throw err;
      }
    },
    [session?.id, setError, workflowStatus],
  );

  const appendToolMessages = useCallback(
    async (messages: Message[]) => {
      if (!session?.id) {
        logger.error('Cannot append tool messages: no active session');
        return;
      }

      logger.info('Appending tool messages', {
        sessionId: session.id,
        count: messages.length,
      });

      try {
        const messagesForRust: RustMessage[] = messages.map(toRustMessage);

        const request: InjectMessagesRequest = {
          sessionId: session.id,
          messages: messagesForRust,
        };

        await safeInvoke<AgentResponse>('agent_append_tool_messages', {
          request,
        });
      } catch (err) {
        logger.error('Failed to append tool messages', err);
        const errorMessage = err instanceof Error ? err.message : String(err);
        setError(errorMessage);
        throw err;
      }
    },
    [session?.id, setError],
  );

  const submit = useCallback(
    async (message: Message) => {
      if (!session?.id) {
        logger.error('Cannot submit: no active session');
        return;
      }

      if (isSessionLoading) {
        const errorMessage = 'Cannot submit while session is still loading';
        logger.warn(errorMessage, {
          sessionId: session.id,
          messageId: message.id,
        });
        setError(errorMessage);
        throw new Error(errorMessage);
      }

      logger.info('Submitting message through injection path', {
        sessionId: session.id,
        messageId: message.id,
        status: workflowStatus,
      });

      await injectMessages([message]);
    },
    [injectMessages, isSessionLoading, session?.id, setError, workflowStatus],
  );

  const cancel = useCallback(async () => {
    if (!session?.id) {
      logger.error('Cannot cancel: no active session');
      return;
    }

    logger.info('Cancelling workflow', { sessionId: session.id });

    clearStreamingMessage(session.id);

    try {
      const response = await safeInvoke<AgentResponse<CancelWorkflowResult>>(
        'agent_cancel_workflow',
        {
          sessionId: session.id,
        },
      );
      return response.data;
    } catch (err) {
      logger.error('Failed to cancel workflow', err);
      const errorMessage = err instanceof Error ? err.message : String(err);
      setError(errorMessage);
    }
  }, [session?.id, clearStreamingMessage, setError]);

  const cancelPendingPrompt = useCallback(
    async (messageId: string) => {
      if (!session?.id) {
        logger.error('Cannot cancel pending prompt: no active session');
        return;
      }

      try {
        await cancelAgentPendingPrompt(session.id, messageId);
      } catch (err) {
        logger.error('Failed to cancel pending prompt', err);
        const errorMessage = err instanceof Error ? err.message : String(err);
        setError(errorMessage);
        throw err;
      }
    },
    [session?.id, setError],
  );

  const setPendingPromptTier = useCallback(
    async (messageId: string, tier: PendingQueueTier) => {
      if (!session?.id) {
        logger.error('Cannot update pending prompt tier: no active session');
        return;
      }

      try {
        await setAgentPendingPromptTier(session.id, messageId, tier);
      } catch (err) {
        // Rethrow so LayeredPendingQueue can toast; the backend re-emits
        // PendingQueueUpdated on success, which refreshes this state.
        logger.error('Failed to update pending prompt tier', err);
        throw err;
      }
    },
    [session?.id],
  );

  const retryMessage = useCallback(async () => {
    if (!session?.id) {
      logger.error('Cannot retry: no active session');
      return;
    }

    logger.info('Retrying workflow after error', {
      sessionId: session.id,
    });

    try {
      await resumeSession();
    } catch (err) {
      logger.error('Failed to retry workflow', err);
      throw err;
    }
  }, [session?.id, resumeSession]);

  const regenerateLastTurnAction = useCallback(async () => {
    if (!session?.id) {
      logger.error('Cannot regenerate: no active session');
      return;
    }

    if (workflowStatus !== 'idle') {
      logger.error('Cannot regenerate: session is not idle', {
        sessionId: session.id,
        workflowStatus,
      });
      return;
    }

    logger.info('Regenerating last assistant turn', {
      sessionId: session.id,
    });

    clearStreamingMessage(session.id);

    try {
      await regenerateLastTurn();
    } catch (err) {
      logger.error('Failed to regenerate last turn', err);
      const errorMessage = err instanceof Error ? err.message : String(err);
      setError(errorMessage);
      throw err;
    }
  }, [
    clearStreamingMessage,
    regenerateLastTurn,
    session?.id,
    setError,
    workflowStatus,
  ]);

  const requestOpenModelPicker = useCallback(() => {
    setModelPickerOpenRequest((value) => value + 1);
  }, []);

  // #3578: edit-and-resend — the composer listens on the seq counter.
  // #3753: `editingMessageId` turns the prefill into a full edit-and-rerun.
  const prefillComposer = useCallback(
    (text: string, editingMessageId: string | null = null) => {
      setComposerPrefill((previous) => ({
        seq: (previous?.seq ?? 0) + 1,
        text,
        editingMessageId,
      }));
    },
    [],
  );

  // #3753: leave edit mode without sending. The seq stays, so the composer
  // effect does not re-apply the prefill text; the composer restores its own
  // pre-edit text (AgentChatInput).
  const exitMessageEdit = useCallback(() => {
    setComposerPrefill((previous) =>
      previous ? { ...previous, editingMessageId: null } : previous,
    );
  }, []);

  // #3753: same guard shape as `regenerateLastTurnAction`; unlike regenerate
  // this throws when the session is not idle, because the caller (the submit
  // path) must keep the edited text instead of reporting success.
  const editUserMessageAction = useCallback(
    async (messageId: string, message: Message) => {
      if (!session?.id) {
        logger.error('Cannot edit message: no active session');
        throw new Error('No active session');
      }

      if (workflowStatus !== 'idle') {
        logger.error('Cannot edit message: session is not idle', {
          sessionId: session.id,
          workflowStatus,
        });
        throw new Error(`Cannot edit while the session is ${workflowStatus}`);
      }

      logger.info('Editing user message and rerunning', {
        sessionId: session.id,
        messageId,
      });

      try {
        await editUserMessage(messageId, message);
      } catch (err) {
        logger.error('Failed to edit user message', err);
        const errorMessage = err instanceof Error ? err.message : String(err);
        setError(errorMessage);
        throw err;
      }
    },
    [editUserMessage, session?.id, setError, workflowStatus],
  );

  const stateValue: AgentChatStateContextValue = useMemo(
    () => ({
      isSessionLoading,
      isProxyReady,
      pendingQueue,
      error,
      llmError,
      retryAfterModelChange,
      llmRetry,
      workflowStatus,
      serviceContexts,
      modelPickerOpenRequest,
      composerPrefill,
    }),
    [
      isSessionLoading,
      isProxyReady,
      pendingQueue,
      error,
      llmError,
      retryAfterModelChange,
      llmRetry,
      workflowStatus,
      serviceContexts,
      modelPickerOpenRequest,
      composerPrefill,
    ],
  );

  const messagesValue: AgentChatMessagesContextValue = useMemo(
    () => ({
      messages: displayMessages,
    }),
    [displayMessages],
  );

  const lastDisplayMessage = displayMessages[displayMessages.length - 1];
  const lastDisplayMessageId = lastDisplayMessage?.id;
  // Snapshot last message only when its id changes so streaming token rewrites
  // do not notify panel/workspace refresh subscribers.
  const messageTailValue: AgentChatMessageTailContextValue = useMemo(
    () => ({
      lastMessage: lastDisplayMessageId ? lastDisplayMessage : undefined,
    }),
    // lastDisplayMessage is intentionally omitted: identity is lastDisplayMessageId.
    [lastDisplayMessageId],
  );

  const actionsValue: AgentChatActionsContextValue = useMemo(
    () => ({
      submit,
      cancel,
      cancelPendingPrompt,
      setPendingPromptTier,
      retryMessage,
      regenerateLastTurn: regenerateLastTurnAction,
      editUserMessage: editUserMessageAction,
      updateServiceContexts,
      injectMessages,
      appendToolMessages,
      resume: resumeSession,
      requestOpenModelPicker,
      prefillComposer,
      exitMessageEdit,
    }),
    [
      submit,
      cancel,
      cancelPendingPrompt,
      setPendingPromptTier,
      retryMessage,
      regenerateLastTurnAction,
      editUserMessageAction,
      updateServiceContexts,
      injectMessages,
      appendToolMessages,
      resumeSession,
      requestOpenModelPicker,
      prefillComposer,
      exitMessageEdit,
    ],
  );

  return (
    <AgentChatStateContext.Provider value={stateValue}>
      <AgentChatMessageTailContext.Provider value={messageTailValue}>
        <AgentChatMessagesContext.Provider value={messagesValue}>
          <AgentChatActionsContext.Provider value={actionsValue}>
            {children}
          </AgentChatActionsContext.Provider>
        </AgentChatMessagesContext.Provider>
      </AgentChatMessageTailContext.Provider>
    </AgentChatStateContext.Provider>
  );
}

export function useAgentChatState(): AgentChatStateContextValue {
  const context = useContext(AgentChatStateContext);
  if (!context) {
    throw new Error('useAgentChatState must be used within AgentChatProvider');
  }
  return context;
}

export function useAgentChatMessages(): AgentChatMessagesContextValue {
  const context = useContext(AgentChatMessagesContext);
  if (!context) {
    throw new Error(
      'useAgentChatMessages must be used within AgentChatProvider',
    );
  }
  return context;
}

export function useAgentChatMessageTail(): AgentChatMessageTailContextValue {
  const context = useContext(AgentChatMessageTailContext);
  if (!context) {
    throw new Error(
      'useAgentChatMessageTail must be used within AgentChatProvider',
    );
  }
  return context;
}

export function useAgentChatActions(): AgentChatActionsContextValue {
  const context = useContext(AgentChatActionsContext);
  if (!context) {
    throw new Error(
      'useAgentChatActions must be used within AgentChatProvider',
    );
  }
  return context;
}

export function useAgentChat() {
  const state = useAgentChatState();
  const { messages } = useAgentChatMessages();
  const actions = useAgentChatActions();

  return {
    ...state,
    messages,
    ...actions,
  };
}
