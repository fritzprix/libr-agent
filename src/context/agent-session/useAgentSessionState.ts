import { useState, useRef, useCallback, useMemo } from 'react';
import type { AgentSession } from '@/models/agent';
import type { Message, MessageError } from '@/models/chat';
import type {
  AgentRuntimeError,
  MessageCursor,
  PendingUserPromptSummary,
  PreflightTokenMetrics,
  SessionRuntimeState,
  SessionWorkflowStatus,
} from '@/models/agent-ipc';
import { applyViewedAtToSession } from '@/lib/session-utils';
import type {
  ExecutionMode,
  LlmRetryState,
  PendingApproval,
  WorkflowPhase,
} from './types';
import { buildMessageError } from './utils';

const DEFAULT_RUNTIME_STATE: SessionRuntimeState = {
  sequence: 0,
  phase: 'not_started',
  proxy: {
    exists: false,
    mode: 'none',
    ready: false,
  },
  initialization: {
    result: 'pending',
  },
  servers: [],
};

export function useAgentSessionState() {
  const [session, setSession] = useState<AgentSession | null>(null);
  // #3829: the blocking loader must stay mounted for the whole pending-open
  // window — runtime phase events can settle faster than the open invoke
  // returns on warm sessions.
  const [isSessionOpening, setIsSessionOpening] = useState(false);
  const [messages, setMessages] = useState<Message[]>([]);
  const [isLoadingOlderMessages, setIsLoadingOlderMessages] = useState(false);
  const [hasOlderMessages, setHasOlderMessages] = useState(false);
  const [oldestMessageCursor, setOldestMessageCursor] =
    useState<MessageCursor | null>(null);
  const [error, setErrorState] = useState<MessageError | null>(null);
  const [llmError, setLlmErrorState] = useState<MessageError | null>(null);
  // #3397: true once the model changed while an error was showing, so the
  // error bubble offers Retry again even for errors that are not recoverable.
  const [retryAfterModelChange, setRetryAfterModelChange] = useState(false);
  // #3398: the automatic-retry notice while a failed call retries itself;
  // cleared when the answer starts or the turn ends.
  const [llmRetry, setLlmRetry] = useState<LlmRetryState | null>(null);
  const [workflowStatus, setWorkflowStatus] =
    useState<SessionWorkflowStatus>('idle');
  const [workflowPhase, setWorkflowPhase] = useState<WorkflowPhase>('idle');
  const [runtimeState, setRuntimeState] = useState<SessionRuntimeState>(
    DEFAULT_RUNTIME_STATE,
  );
  // Frontend hydration is independent of backend MCP/runtime phase (#3821).
  // Start true so the first mount frame stays in the loading state.
  const [isHydratingSession, setIsHydratingSession] = useState(true);
  const [preflightTokenMetrics, setPreflightTokenMetrics] =
    useState<PreflightTokenMetrics | null>(null);
  const [pendingApprovals, setPendingApprovals] = useState<PendingApproval[]>(
    [],
  );
  const [pendingUserPrompt, setPendingUserPrompt] =
    useState<PendingUserPromptSummary | null>(null);
  const [executionMode, setExecutionMode] = useState<ExecutionMode>('normal');

  const workflowPhaseRef = useRef(workflowPhase);
  workflowPhaseRef.current = workflowPhase;

  const setError = useCallback(
    (nextError: string | AgentRuntimeError | null) => {
      setErrorState(nextError ? buildMessageError(nextError) : null);
      // #3397: a new (or cleared) error starts a fresh cycle — the flag only
      // means "model changed while THIS error was showing".
      setRetryAfterModelChange(false);
    },
    [],
  );

  const setLlmError = useCallback(
    (
      nextError:
        | MessageError
        | null
        | ((prev: MessageError | null) => MessageError | null),
    ) => {
      setLlmErrorState(nextError);
      setRetryAfterModelChange(false);
    },
    [],
  );

  const markModelChangedSinceError = useCallback(() => {
    setRetryAfterModelChange(true);
  }, []);

  const applyLocalViewedAt = useCallback((viewedAt: Date) => {
    setSession((prev) =>
      prev ? applyViewedAtToSession(prev, viewedAt) : prev,
    );
  }, []);

  const addMessage = useCallback((message: Message) => {
    setMessages((prev) => {
      if (prev.some((m) => m.id === message.id)) return prev;
      return [...prev, message];
    });
  }, []);

  const clearSessionHistory = useCallback(() => {
    setMessages([]);
    setHasOlderMessages(false);
    setOldestMessageCursor(null);
    setPendingApprovals([]);
    setPendingUserPrompt(null);
    setErrorState(null);
    setLlmRetry(null);
    setLlmError(null);
    setRetryAfterModelChange(false);
    setWorkflowStatus('idle');
    setWorkflowPhase('idle');
    setPreflightTokenMetrics(null);
    setSession((prev) => (prev ? { ...prev, status: 'idle' } : prev));
  }, []);

  const applyExecutionMode = useCallback((mode: ExecutionMode) => {
    setExecutionMode(mode);
    setSession((previous) =>
      previous ? { ...previous, executionMode: mode } : previous,
    );
  }, []);

  const prependMessages = useCallback((olderMessages: Message[]) => {
    if (olderMessages.length === 0) {
      return;
    }

    setMessages((prev) => {
      const existingIds = new Set(prev.map((message) => message.id));
      const dedupedOlder = olderMessages.filter(
        (message) => !existingIds.has(message.id),
      );

      if (dedupedOlder.length === 0) {
        return prev;
      }

      return [...dedupedOlder, ...prev];
    });
  }, []);

  const setters = useMemo(
    () => ({
      setSession,
      setIsSessionOpening,
      setMessages,
      setIsLoadingOlderMessages,
      setHasOlderMessages,
      setOldestMessageCursor,
      setError,
      setLlmError,
      markModelChangedSinceError,
      setLlmRetry,
      setWorkflowStatus,
      setWorkflowPhase,
      setRuntimeState,
      setIsHydratingSession,
      setPreflightTokenMetrics,
      setPendingApprovals,
      setPendingUserPrompt,
      setExecutionMode,
      applyLocalViewedAt,
      addMessage,
      prependMessages,
      clearSessionHistory,
      applyExecutionMode,
    }),
    [
      setSession,
      setIsSessionOpening,
      setMessages,
      setIsLoadingOlderMessages,
      setHasOlderMessages,
      setOldestMessageCursor,
      setError,
      setLlmError,
      markModelChangedSinceError,
      setLlmRetry,
      setWorkflowStatus,
      setWorkflowPhase,
      setRuntimeState,
      setIsHydratingSession,
      setPreflightTokenMetrics,
      setPendingApprovals,
      setPendingUserPrompt,
      setExecutionMode,
      applyLocalViewedAt,
      addMessage,
      prependMessages,
      clearSessionHistory,
      applyExecutionMode,
    ],
  );

  const initializationStep: {
    step: string;
    status: 'running' | 'complete' | 'error';
  } | null = runtimeState.initialization.currentStep
    ? {
        step: runtimeState.initialization.currentStep,
        status:
          runtimeState.phase === 'failed'
            ? 'error'
            : runtimeState.phase === 'ready' ||
                runtimeState.phase === 'degraded'
              ? 'complete'
              : 'running',
      }
    : null;

  const isProxyReady = runtimeState.proxy.ready;

  return {
    state: {
      session,
      messages,
      // MCP `initializing` is not session loading — show the chat once open returns;
      // proxy readiness / discovery toasts gate send and MCP progress separately.
      // `isHydratingSession` keeps loading true while openAgentSession/getAssistant
      // are in flight, even if runtime events already left the hydrating phase (#3821).
      isSessionLoading:
        isHydratingSession ||
        runtimeState.phase === 'hydrating' ||
        session?.status === 'provisioning',
      isSessionOpening,
      isProxyReady,
      isLoadingOlderMessages,
      hasOlderMessages,
      oldestMessageCursor,
      error,
      llmError,
      retryAfterModelChange,
      llmRetry,
      workflowStatus,
      workflowPhase,
      runtimeState,
      preflightTokenMetrics,
      initializationStep,
      pendingApprovals,
      pendingUserPrompt,
      executionMode,
    },
    refs: {
      workflowPhaseRef,
    },
    setters,
  };
}
