import React, { createContext, useContext, useMemo, useCallback } from 'react';
import { useAgentSessionListActions } from './AgentSessionListContext';
import { useAgentSessionState as useAgentSessionStateLogic } from './agent-session/useAgentSessionState';
import { useAgentSessionEvents } from './agent-session/useAgentSessionEvents';
import { useAgentSessionActionsLogic } from './agent-session/useAgentSessionActions';
import { useLLMService } from './LLMServiceContext';
import type {
  AgentSessionStateContextValue,
  AgentSessionActionsContextValue,
  SessionGoneReason,
} from './agent-session/types';

// Re-export types so we don't break existing imports
export * from './agent-session/types';

const AgentSessionStateContext = createContext<
  AgentSessionStateContextValue | undefined
>(undefined);
const AgentSessionActionsContext = createContext<
  AgentSessionActionsContextValue | undefined
>(undefined);

interface AgentSessionProviderProps {
  children: React.ReactNode;
  sessionId: string;
  /**
   * When false, the provider stays mounted for keep-alive but suppresses
   * user-visible side effects (toasts, viewed-at on focus, compacted refresh).
   */
  isActive?: boolean;
  /** Called once the session is known to be deleted / missing. */
  onSessionGone?: (sessionId: string, reason: SessionGoneReason) => void;
}

export function AgentSessionProvider({
  children,
  sessionId,
  isActive = true,
  onSessionGone,
}: AgentSessionProviderProps) {
  const { markSessionViewed, clearPendingApproval, renameSession } =
    useAgentSessionListActions();
  const { refreshCompactedRange, clearStreamingMessage } = useLLMService();
  const stateProps = useAgentSessionStateLogic();

  React.useEffect(() => {
    if (!isActive) {
      return;
    }
    void refreshCompactedRange(sessionId);
  }, [refreshCompactedRange, sessionId, isActive]);

  const persistViewedAt = useCallback(
    async (viewedAt = new Date()) => {
      stateProps.setters.applyLocalViewedAt(viewedAt);
      await markSessionViewed(sessionId, viewedAt);
    },
    [stateProps.setters, markSessionViewed, sessionId],
  );

  const acknowledgeSessionAttention = useCallback(
    async (viewedAt = new Date()) => {
      await persistViewedAt(viewedAt);
    },
    [persistViewedAt],
  );

  useAgentSessionEvents(sessionId, stateProps, {
    persistViewedAt,
    clearStreamingMessage,
    isActive,
    onSessionGone,
  });

  const customActions = useAgentSessionActionsLogic(sessionId, stateProps, {
    acknowledgeSessionAttention,
    clearPendingApproval,
    renameSessionInList: renameSession,
    onSessionGone,
  });

  const stateValue: AgentSessionStateContextValue = useMemo(
    () => ({
      session: stateProps.state.session,
      messages: stateProps.state.messages,
      isSessionLoading: stateProps.state.isSessionLoading,
      isSessionOpening: stateProps.state.isSessionOpening,
      isProxyReady: stateProps.state.isProxyReady,
      isLoadingOlderMessages: stateProps.state.isLoadingOlderMessages,
      hasOlderMessages: stateProps.state.hasOlderMessages,
      error: stateProps.state.error,
      llmError: stateProps.state.llmError,
      retryAfterModelChange: stateProps.state.retryAfterModelChange,
      llmRetry: stateProps.state.llmRetry,
      workflowStatus: stateProps.state.workflowStatus,
      workflowPhase: stateProps.state.workflowPhase,
      runtimeState: stateProps.state.runtimeState,
      preflightTokenMetrics: stateProps.state.preflightTokenMetrics,
      initializationStep: stateProps.state.initializationStep,
      pendingApprovals: stateProps.state.pendingApprovals,
      pendingUserPrompt: stateProps.state.pendingUserPrompt,
      executionMode: stateProps.state.executionMode,
    }),
    [
      stateProps.state.session,
      stateProps.state.messages,
      stateProps.state.isSessionLoading,
      stateProps.state.isSessionOpening,
      stateProps.state.isProxyReady,
      stateProps.state.isLoadingOlderMessages,
      stateProps.state.hasOlderMessages,
      stateProps.state.error,
      stateProps.state.llmError,
      stateProps.state.retryAfterModelChange,
      stateProps.state.llmRetry,
      stateProps.state.workflowStatus,
      stateProps.state.workflowPhase,
      stateProps.state.runtimeState,
      stateProps.state.preflightTokenMetrics,
      stateProps.state.initializationStep,
      stateProps.state.pendingApprovals,
      stateProps.state.pendingUserPrompt,
      stateProps.state.executionMode,
    ],
  );

  const actionsValue: AgentSessionActionsContextValue = useMemo(
    () => ({
      ...customActions,
      clearSessionHistory: stateProps.setters.clearSessionHistory,
      applyExecutionMode: stateProps.setters.applyExecutionMode,
      addMessage: stateProps.setters.addMessage,
      setError: stateProps.setters.setError,
      markModelChangedSinceError: stateProps.setters.markModelChangedSinceError,
    }),
    [
      customActions,
      stateProps.setters.clearSessionHistory,
      stateProps.setters.applyExecutionMode,
      stateProps.setters.addMessage,
      stateProps.setters.setError,
      stateProps.setters.markModelChangedSinceError,
    ],
  );

  return (
    <AgentSessionStateContext.Provider value={stateValue}>
      <AgentSessionActionsContext.Provider value={actionsValue}>
        {children}
      </AgentSessionActionsContext.Provider>
    </AgentSessionStateContext.Provider>
  );
}

export function useAgentSessionState(): AgentSessionStateContextValue {
  const context = useContext(AgentSessionStateContext);
  if (!context) {
    throw new Error(
      'useAgentSessionState must be used within AgentSessionProvider',
    );
  }
  return context;
}

export function useOptionalAgentSessionState():
  | AgentSessionStateContextValue
  | undefined {
  return useContext(AgentSessionStateContext);
}

export function useAgentSessionActions(): AgentSessionActionsContextValue {
  const context = useContext(AgentSessionActionsContext);
  if (!context) {
    throw new Error(
      'useAgentSessionActions must be used within AgentSessionProvider',
    );
  }
  return context;
}

export function useAgentSession() {
  const state = useAgentSessionState();
  const actions = useAgentSessionActions();

  return {
    ...state,
    ...actions,
  };
}
