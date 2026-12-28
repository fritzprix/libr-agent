import { useEffect, useRef } from 'react';
import { toast } from 'sonner';
import { useNavigate } from 'react-router-dom';
import { listen } from '@tauri-apps/api/event';
import { openAgentSession } from '@/lib/backend/agent-commands';
import { isSessionNotFoundError } from '@/lib/backend/session-errors';
import { getAssistant } from '@/lib/backend/assistants';
import { getLogger } from '@/lib/logger';
import i18n from '@/lib/i18n';
import { mapSessionMetadataToAgentSession } from '@/lib/session-metadata';
import { messageErrorFromLastError } from '@/lib/session-last-error';
import { setWaitingForSlot } from '@/lib/waiting-slot';
import {
  rustMessageToMessage,
  type Assistant,
  type Message,
} from '@/models/chat';
import type {
  AgentEventPayload,
  PendingApproval,
  SessionGoneReason,
} from './types';
import { buildMessageError, syncSessionMetadataFromBackend } from './utils';
import { buildFallbackNoticeMessage } from './fallback-notice';
import type { useAgentSessionState } from './useAgentSessionState';
import type {
  AgentOpenSessionResponse,
  PreflightTokenMetrics,
  SessionRuntimeState,
} from '@/models/agent-ipc';
import { hookStoppedTurnNotice } from './workflowStopNotice';
import {
  getOpenSessionView,
  invalidateOpenSessionView,
  isWarmOpenSessionView,
  putOpenSessionView,
  syncOpenSessionViewStatus,
} from './openSessionViewCache';
import {
  mergeOpenSessionMessages,
  mergePendingApprovals,
} from './mergeOpenSessionState';
import {
  applyWorkflowInactiveCleanup,
  isInactiveWorkflowStatus,
  stripMessageStreamingFlags,
} from './workflow-inactive-cleanup';
import { pickRuntimeState } from './runtimeStateApply';

const logger = getLogger('AgentSessionEvents');

const HYDRATING_RUNTIME_STATE: SessionRuntimeState = {
  sequence: 0,
  phase: 'hydrating',
  proxy: {
    exists: false,
    mode: 'none',
    ready: false,
  },
  initialization: {
    currentStep: 'Starting session...',
    result: 'pending',
  },
  servers: [],
};

function createRuntimeFailureState(errorMessage: string): SessionRuntimeState {
  return {
    sequence: 0,
    phase: 'failed',
    proxy: {
      exists: false,
      mode: 'none',
      ready: false,
    },
    initialization: {
      currentStep: 'Failed to open session',
      result: 'failed',
      error: errorMessage,
    },
    servers: [],
  };
}

type SessionStateSetters = ReturnType<typeof useAgentSessionState>['setters'];

function applyOpenSessionPayload(
  response: AgentOpenSessionResponse,
  setters: SessionStateSetters,
  options: {
    assistant?: Assistant;
    clearStreamingOnInactive: () => void;
    /** When true, preserve event-arrived rows that the open snapshot missed. */
    mergeWithLiveState?: boolean;
  },
): SessionRuntimeState {
  const sessionMetadata = response.session;
  const sessionData = mapSessionMetadataToAgentSession(
    sessionMetadata,
    response.pendingApprovals?.length ?? 0,
    options.assistant,
  );

  setters.setSession(sessionData);
  setters.setWorkflowStatus(sessionData.status);
  setters.applyExecutionMode(sessionData.executionMode);

  const hydratedMessages = response.messages.items.map(rustMessageToMessage);
  const preparedIncoming = isInactiveWorkflowStatus(sessionData.status)
    ? stripMessageStreamingFlags(hydratedMessages)
    : hydratedMessages;
  const incomingApprovals = response.pendingApprovals ?? [];

  if (options.mergeWithLiveState) {
    setters.setMessages((previous: Message[]) =>
      mergeOpenSessionMessages(previous, preparedIncoming),
    );
    setters.setPendingApprovals((previous: PendingApproval[]) =>
      mergePendingApprovals(previous, incomingApprovals),
    );
  } else {
    setters.setMessages(preparedIncoming);
    setters.setPendingApprovals(incomingApprovals);
  }

  // A prompt may have arrived (or been resolved) while open() was in flight, so
  // a merged open must not clear a prompt the events already set.
  const incomingUserPrompt = response.pendingUserPrompt ?? null;
  if (!options.mergeWithLiveState || incomingUserPrompt !== null) {
    setters.setPendingUserPrompt(incomingUserPrompt);
  }

  // A session reopened in `error` status rebuilds its guide from the stored
  // summary (#3399). A merged open must not replace a live error: events that
  // arrived while open() was in flight already own the error state.
  if (!options.mergeWithLiveState && sessionData.status === 'error') {
    const storedError = messageErrorFromLastError(response.lastError);
    if (storedError) {
      setters.setError(storedError);
    }
  } else if (!options.mergeWithLiveState) {
    // The session is running or settled again, so it has no error guide. A
    // warm-cache paint may have restored a stale one a moment ago (#3549):
    // leaving it mounted would show the previous ErrorBubble next to the busy
    // indicator until the next statusChanged event arrives.
    setters.setError(null);
    setters.setLlmError(null);
  }

  // The context gauge is restored from the stored preflight numbers (#3526), so
  // a switch or restart shows the last usage instead of `—`. A merged open keeps
  // a live `preflightTokenMetricsUpdated` that arrived while open() was in
  // flight: that event is newer than the stored snapshot.
  const restoredPreflight = response.preflightTokenMetrics ?? null;
  if (options.mergeWithLiveState) {
    setters.setPreflightTokenMetrics(
      (current: PreflightTokenMetrics | null) => current ?? restoredPreflight,
    );
  } else {
    setters.setPreflightTokenMetrics(restoredPreflight);
  }

  if (isInactiveWorkflowStatus(sessionData.status)) {
    options.clearStreamingOnInactive();
  }
  setters.setHasOlderMessages(response.messages.hasMoreBefore);
  setters.setOldestMessageCursor(response.messages.oldestCursor ?? null);
  // Warm-cache paint and cold open both settle frontend hydration here (#3821).
  setters.setIsHydratingSession(false);

  const nextRuntimeState = response.runtimeState ?? HYDRATING_RUNTIME_STATE;
  // useState updaters run synchronously — capture the reconciled value for the
  // open-view cache so remounts paint Ready when events already advanced past open().
  let appliedRuntimeState = nextRuntimeState;
  setters.setRuntimeState((currentState) => {
    const picked = pickRuntimeState(currentState, nextRuntimeState);
    appliedRuntimeState = picked;
    return picked;
  });
  return appliedRuntimeState;
}

export function useAgentSessionEvents(
  sessionId: string,
  stateProps: ReturnType<typeof useAgentSessionState>,
  actions: {
    persistViewedAt: (viewedAt?: Date) => Promise<void>;
    /** Clears LLM streaming placeholders when the workflow becomes inactive. */
    clearStreamingMessage: (sessionId: string) => void;
    /**
     * Keep-alive inactive panes still receive agent events, but must not mark
     * the session viewed on window focus / visibility changes.
     */
    isActive?: boolean;
    /** The session no longer exists; the host must stop re-opening it. */
    onSessionGone?: (sessionId: string, reason: SessionGoneReason) => void;
  },
) {
  const navigate = useNavigate();
  // react-router's navigate changes identity on every pathname change; keep it
  // out of the open effect deps so switching routes does not re-open sessions.
  const navigateRef = useRef(navigate);
  navigateRef.current = navigate;
  const onSessionGoneRef = useRef(actions.onSessionGone);
  onSessionGoneRef.current = actions.onSessionGone;
  const { setters, refs } = stateProps;
  const isActive = actions.isActive ?? true;
  const clearStreamingOnInactive = () =>
    applyWorkflowInactiveCleanup({
      sessionId,
      clearStreamingMessage: actions.clearStreamingMessage,
      setMessages: setters.setMessages,
    });

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let isMounted = true;
    let liveMutationEpoch = 0;

    const initSession = async () => {
      logger.info('Initializing agent session', { sessionId });
      setters.setError(null);
      setters.setLlmRetry(null);
      setters.setPreflightTokenMetrics(null);
      // Cold open and sessionId changes without remount must stay loading until
      // applyOpenSessionPayload or the catch path settles (#3821).
      setters.setIsHydratingSession(true);

      const cachedView = getOpenSessionView(sessionId);
      if (cachedView && isWarmOpenSessionView(cachedView)) {
        // Paint last-known ready UI immediately; openAgentSession reconciles below.
        applyOpenSessionPayload(cachedView, setters, {
          clearStreamingOnInactive,
        });
      } else {
        setters.setRuntimeState(HYDRATING_RUNTIME_STATE);
      }

      try {
        const unlistenFn = await listen<AgentEventPayload>(
          'agent:event',
          (event) => {
            if (!isMounted) return;

            const payload = event.payload;

            if (
              payload.type !== 'resourceUpdated' &&
              'sessionId' in payload &&
              payload.sessionId !== sessionId
            ) {
              return;
            }

            switch (payload.type) {
              case 'sessionRuntimeStateUpdated': {
                const nextState = payload.runtimeState;
                setters.setRuntimeState((currentState) =>
                  pickRuntimeState(currentState, nextState),
                );
                break;
              }

              case 'preflightTokenMetricsUpdated': {
                // A live preflight outranks the stored snapshot an in-flight
                // open() would apply (#3526).
                liveMutationEpoch += 1;
                setters.setPreflightTokenMetrics(payload.metrics);
                // Keep the warm-switch cache in step, so leaving and returning
                // paints this usage without a backend round trip.
                const cachedView = getOpenSessionView(sessionId);
                if (cachedView) {
                  putOpenSessionView(sessionId, {
                    ...cachedView,
                    preflightTokenMetrics: payload.metrics,
                  });
                }
                break;
              }

              case 'workflowStarted': {
                setters.setError(null);
                setters.setLlmError(null);
                // Keep the warm-switch cache off the stale `error` snapshot
                // (#3549): switching back must not repaint the old error.
                syncOpenSessionViewStatus(sessionId, 'busy');
                logger.info('Workflow started');
                break;
              }

              case 'statusChanged': {
                const newStatus = payload.status;
                setters.setWorkflowStatus(newStatus);
                syncOpenSessionViewStatus(sessionId, newStatus);
                // The turn moved on: the reconnecting line clears (#3398).
                setters.setLlmRetry(null);
                const statusReason = payload.statusReason ?? undefined;
                setters.setSession((prev) =>
                  prev ? { ...prev, status: newStatus, statusReason } : null,
                );

                if (newStatus === 'busy' || newStatus === 'queued') {
                  setters.setError(null);
                  setters.setLlmError(null);
                  setters.setWorkflowPhase(
                    newStatus === 'busy' ? 'thinking' : 'idle',
                  );
                } else if (newStatus === 'idle') {
                  setters.setWorkflowPhase('idle');
                  clearStreamingOnInactive();
                } else if (newStatus === 'error') {
                  setters.setWorkflowPhase('error');
                  clearStreamingOnInactive();
                } else if (newStatus === 'paused') {
                  clearStreamingOnInactive();
                }
                break;
              }

              case 'workflowError': {
                setters.setWorkflowStatus('error');
                // The turn ended in an error: the reconnecting line clears
                // and the error shows instead (#3398).
                setters.setLlmRetry(null);
                const nextError = buildMessageError(payload.error);

                if (
                  nextError.type === 'MALFORMED_FUNCTION_CALL' ||
                  nextError.type === 'JSON_PARSING_ERROR' ||
                  nextError.type === 'EMPTY_SELECTION_ERROR'
                ) {
                  setters.setLlmError(nextError);
                  setters.setError(null);
                } else {
                  setters.setError(nextError);
                  setters.setLlmError(null);
                }
                break;
              }

              case 'messageAdded': {
                liveMutationEpoch += 1;
                // The answer arrived: the reconnecting line clears (#3398).
                setters.setLlmRetry(null);
                const rustMessage = payload.message;
                const newMessage = rustMessageToMessage(rustMessage);

                if (
                  newMessage.role === 'assistant' &&
                  newMessage.isStreaming &&
                  refs.workflowPhaseRef.current === 'thinking'
                ) {
                  setters.setWorkflowPhase('answering');
                  logger.info('Workflow phase: answering');
                }

                setters.setMessages((prev) => {
                  if (prev.some((m) => m.id === newMessage.id)) return prev;
                  return [...prev, newMessage];
                });

                if (!newMessage.isStreaming) {
                  setters.applyLocalViewedAt(new Date(rustMessage.createdAt));
                }

                break;
              }

              case 'messagesRemoved': {
                liveMutationEpoch += 1;
                const removedIds = new Set(payload.messageIds);
                setters.setMessages((prev) =>
                  prev.filter((message) => !removedIds.has(message.id)),
                );
                break;
              }

              case 'toolExecutionStarted': {
                setters.setWorkflowPhase('using_tools');
                logger.info('Workflow phase: using_tools', {
                  toolName: payload.toolName,
                });
                break;
              }

              case 'toolExecutionRequiresApproval': {
                liveMutationEpoch += 1;
                setters.setWorkflowPhase('waiting_approval');
                setters.setPendingApprovals((prev) => {
                  if (prev.some((p) => p.toolCallId === payload.toolCallId)) {
                    return prev;
                  }
                  return [
                    ...prev,
                    {
                      toolCallId: payload.toolCallId,
                      toolName: payload.toolName,
                      arguments: payload.arguments,
                      approvalKind: payload.approvalKind,
                      requestId: payload.requestId,
                      description: payload.description,
                      inputPreview: payload.inputPreview,
                    },
                  ];
                });
                logger.info('Workflow phase: waiting_approval', {
                  toolName: payload.toolName,
                });
                break;
              }

              case 'toolExecutionCompleted': {
                break;
              }

              case 'circuitBreakerTriggered': {
                logger.warn('Circuit breaker triggered', {
                  toolName: payload.toolName,
                  count: payload.count,
                  action: payload.action,
                });
                break;
              }

              case 'llmFallbackNotice': {
                // The primary model failed; show why and which model answers now (#2961).
                liveMutationEpoch += 1;
                const notice = buildFallbackNoticeMessage(payload);
                setters.setMessages((prev) => [...prev, notice]);
                logger.warn('Completion fell back to the fallback model', {
                  statusCode: payload.statusCode,
                  fallbackProvider: payload.fallbackProvider,
                  fallbackModel: payload.fallbackModel,
                });
                break;
              }

              case 'llmEffortOmitted': {
                // The server rejected this effort; the client now remembers
                // the level the retry applied (#3256, #3275). One toast per
                // event; the backend fires it only the first time per
                // server+model+effort.
                toast.info(
                  payload.applied
                    ? i18n.t('agent.chat.effortFallbackNotice', {
                        effort: payload.effort,
                        applied: payload.applied,
                      })
                    : i18n.t('agent.chat.effortOmittedNotice', {
                        effort: payload.effort,
                      }),
                  { id: `effort-omitted:${sessionId}` },
                );
                logger.info(
                  'Completion fell back from a rejected reasoning effort',
                  {
                    sessionId,
                    effort: payload.effort,
                    applied: payload.applied,
                  },
                );
                break;
              }

              case 'llmRetrying': {
                // The client retries the failed call on its own: show the
                // neutral reconnecting line while the retry runs (#3398).
                setters.setLlmRetry({
                  attempt: payload.attempt,
                  maxRetries: payload.maxRetries,
                });
                break;
              }

              case 'llmStreamDelta': {
                // The answer started streaming: the reconnecting line clears
                // (#3398). The live message itself is handled by
                // useRustStreamListener on this same channel.
                setters.setLlmRetry(null);
                break;
              }

              case 'toolExecutionApprovalResolved': {
                liveMutationEpoch += 1;
                setters.setPendingApprovals((prev) =>
                  prev.filter((p) => p.toolCallId !== payload.toolCallId),
                );

                if (payload.approved) {
                  setters.setWorkflowPhase('using_tools');
                }
                break;
              }

              case 'userPromptRequested': {
                liveMutationEpoch += 1;
                setters.setPendingUserPrompt({
                  requestId: payload.requestId,
                  kind: payload.payload.kind,
                  payload: payload.payload,
                  createdAt: new Date().toISOString(),
                });
                setters.setWorkflowPhase('waiting_approval');
                logger.info('User prompt requested', {
                  requestId: payload.requestId,
                  kind: payload.payload.kind,
                });
                break;
              }

              case 'userPromptResolved': {
                liveMutationEpoch += 1;
                setters.setPendingUserPrompt((currentPrompt) =>
                  currentPrompt?.requestId === payload.requestId
                    ? null
                    : currentPrompt,
                );
                logger.info('User prompt resolved', {
                  requestId: payload.requestId,
                  outcome: payload.outcome,
                });
                break;
              }

              case 'channelPermissionRequest': {
                liveMutationEpoch += 1;
                setters.setWorkflowPhase('waiting_approval');
                setters.setPendingApprovals((prev) => {
                  if (prev.some((p) => p.toolCallId === payload.toolCallId)) {
                    return prev;
                  }
                  return [
                    ...prev,
                    {
                      toolCallId: payload.toolCallId,
                      toolName: payload.toolName,
                      arguments: payload.inputPreview,
                      approvalKind: payload.approvalKind,
                      requestId: payload.requestId,
                      description: payload.description,
                      inputPreview: payload.inputPreview,
                    },
                  ];
                });
                break;
              }

              case 'resourceUpdated': {
                if (
                  payload.resourceType !== 'session' ||
                  payload.resourceId !== sessionId
                ) {
                  break;
                }

                if (payload.action === 'delete') {
                  invalidateOpenSessionView(sessionId);
                  logger.info('Session deleted via resourceUpdated event', {
                    sessionId,
                  });
                  onSessionGoneRef.current?.(sessionId, 'deleted');
                  break;
                }

                if (payload.action === 'clear') {
                  liveMutationEpoch += 1;
                  setters.clearSessionHistory();
                  invalidateOpenSessionView(sessionId);
                  logger.info(
                    'Session history cleared via resourceUpdated event',
                  );
                  break;
                }

                if (payload.action === 'update') {
                  void syncSessionMetadataFromBackend(sessionId, setters);
                }
                break;
              }

              case 'hookStoppedNotice': {
                const reason = payload.stopReason.trim();
                if (reason) {
                  toast(reason);
                }
                logger.info('Hook stopped turn while queued prompt continues', {
                  sessionId,
                });
                break;
              }

              case 'workflowCompleted': {
                // Soft cancel → paused (resume). Terminate / natural stop → idle.
                const nextStatus =
                  payload.reason === 'cancelled' ? 'paused' : 'idle';
                setters.setWorkflowStatus(nextStatus);
                syncOpenSessionViewStatus(sessionId, nextStatus);
                // The turn ended: the reconnecting line clears (#3398).
                setters.setLlmRetry(null);
                setters.setSession((prev) =>
                  prev ? { ...prev, status: nextStatus } : null,
                );
                setters.setWorkflowPhase('idle');
                setters.setPendingUserPrompt(null);
                clearStreamingOnInactive();
                // A hook stopped the turn: surface its stopReason (#3004 G3.1).
                const stopNotice = hookStoppedTurnNotice(payload);
                if (stopNotice) {
                  toast(stopNotice);
                }
                logger.info('Workflow phase: idle', {
                  sessionId,
                  reason: payload.reason,
                  status: nextStatus,
                });
                break;
              }
            }
          },
        );

        if (!isMounted) {
          unlistenFn();
          return;
        }
        unlisten = unlistenFn;

        const mutationEpochAtOpen = liveMutationEpoch;
        // #3829: flag the pending open so the blocking loader stays mounted
        // for the whole window. The backend's creation burst can emit
        // Initializing/Ready events faster than this invoke returns on warm
        // sessions; without the flag the phase flip unmounts the loader
        // between mount and settle (the hydration-overlay snapshot screen
        // timed out on windows-latest/macos-15, runs 52187821401/52192850995).
        setters.setIsSessionOpening(true);
        let response;
        try {
          response = await openAgentSession(sessionId);
        } finally {
          if (isMounted) setters.setIsSessionOpening(false);
        }
        if (!isMounted) return;

        // Prefer the session id returned by open (should match the route).
        const resolvedSessionId = response.session.id;
        if (resolvedSessionId !== sessionId) {
          logger.info('Normalizing session route to opened session id', {
            from: sessionId,
            to: resolvedSessionId,
          });
          putOpenSessionView(resolvedSessionId, {
            ...response,
            runtimeState: response.runtimeState ?? HYDRATING_RUNTIME_STATE,
          });
          navigateRef.current(`/agent/${resolvedSessionId}`, {
            replace: true,
          });
          return;
        }

        if (!isMounted) return;

        // #3435: the fresh open response carries the live waiting-for-slot
        // flag. Warm-cache paints above must never write here: a stale
        // cached `true` could resurrect a wait that already ended.
        setWaitingForSlot(sessionId, response.waitingForSlot === true);

        const assistant = response.session.assistantId
          ? await getAssistant(response.session.assistantId)
          : undefined;
        if (!isMounted) return;

        const appliedRuntimeState = applyOpenSessionPayload(response, setters, {
          assistant,
          clearStreamingOnInactive,
          // Only merge when agent:event mutated transcript/approvals during open;
          // otherwise replace so warm-cache paint can be fully reconciled from DB.
          mergeWithLiveState: liveMutationEpoch !== mutationEpochAtOpen,
        });
        putOpenSessionView(sessionId, {
          ...response,
          runtimeState: appliedRuntimeState,
        });

        void actions.persistViewedAt().catch((err) => {
          logger.error(
            'Failed to mark session viewed during initialization',
            err,
          );
        });
      } catch (err) {
        if (!isMounted) return;
        invalidateOpenSessionView(sessionId);
        const errorMessage = err instanceof Error ? err.message : String(err);
        logger.error('Failed to initialize session', err);
        setters.setSession(null);
        setters.setMessages([]);
        setters.setHasOlderMessages(false);
        setters.setOldestMessageCursor(null);
        setters.setPendingApprovals([]);
        setters.applyExecutionMode('normal');
        setters.setWorkflowStatus('error');
        setters.setWorkflowPhase('error');
        setters.setLlmError(null);
        setters.setRuntimeState(createRuntimeFailureState(errorMessage));
        setters.setError(errorMessage);
        setters.setIsHydratingSession(false);
        if (isSessionNotFoundError(err)) {
          onSessionGoneRef.current?.(sessionId, 'not_found');
        }
      }
    };

    initSession();

    return () => {
      isMounted = false;
      if (unlisten) unlisten();
    };
  }, [sessionId, actions.persistViewedAt, actions.clearStreamingMessage]);

  useEffect(() => {
    if (!isActive) {
      return;
    }

    const markViewedOnReturn = () => {
      if (document.visibilityState === 'hidden') {
        return;
      }
      void actions.persistViewedAt().catch((err) => {
        logger.error('Failed to persist viewed state after focus change', err);
      });
    };

    window.addEventListener('focus', markViewedOnReturn);
    document.addEventListener('visibilitychange', markViewedOnReturn);

    return () => {
      window.removeEventListener('focus', markViewedOnReturn);
      document.removeEventListener('visibilitychange', markViewedOnReturn);
    };
  }, [actions.persistViewedAt, isActive]);
}
