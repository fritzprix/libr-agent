import {
  createContext,
  ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import type { Message } from '@/models/chat';
import { getLogger } from '@/lib/logger';
import { useSettings } from './SettingsContext';
import { useLLMExecutionState } from './llm/useLLMExecutionState';
import { useLLMListener } from './llm/useLLMListener';
import { useRustStreamListener } from './llm/useRustStreamListener';
import type { LLMServiceContextValue } from './llm/types';
import { getAgentCompactContext } from '@/lib/backend/agent-commands';

// Re-export types for consumers
export type { LLMServiceContextValue } from './llm/types';

const logger = getLogger('LLMServiceContext');

const LLMServiceContext = createContext<LLMServiceContextValue | undefined>(
  undefined,
);
const LLMStreamingMessagesContext = createContext<
  Map<string, Partial<Message>> | undefined
>(undefined);

/**
 * Hook to access LLM Service Context
 */
export function useLLMService(): LLMServiceContextValue {
  const context = useContext(LLMServiceContext);
  if (!context) {
    throw new Error('useLLMService must be used within LLMServiceProvider');
  }
  return context;
}

/**
 * Read the LLM service when a provider is mounted, without requiring one.
 *
 * For components that only need a hint (for example whether a session is
 * compacting) and must still render in a tree that has no LLM provider.
 */
export function useOptionalLLMService(): LLMServiceContextValue | undefined {
  return useContext(LLMServiceContext);
}

export function useStreamingMessages(): Map<string, Partial<Message>> {
  const context = useContext(LLMStreamingMessagesContext);
  if (!context) {
    throw new Error(
      'useStreamingMessages must be used within LLMServiceProvider',
    );
  }
  return context;
}

export function useStreamingMessage(
  sessionId: string | undefined,
): Partial<Message> | undefined {
  const streamingMessages = useStreamingMessages();
  return useMemo(() => {
    if (!sessionId) {
      return undefined;
    }
    return streamingMessages.get(sessionId);
  }, [sessionId, streamingMessages]);
}

interface LLMServiceProviderProps {
  children: ReactNode;
}

/**
 * Global LLM Service Provider
 * Lives at the App level and never unmounts
 * Provides centralized LLM execution for both UI and Agent workflows
 */
export function LLMServiceProvider({ children }: LLMServiceProviderProps) {
  const { value: settings } = useSettings();

  // Use ref to always access latest settings in event listeners
  const settingsRef = useRef(settings);
  const prevStrategyRef = useRef(settings.contextStrategy);
  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  const [streamingMessages, setStreamingMessages] = useState<
    Map<string, Partial<Message>>
  >(new Map());

  /**
   * Clear streaming message for a specific session
   * This is called by AgentChatContext after persisting the message
   */
  const clearStreamingMessage = useCallback((sessionId: string) => {
    logger.debug('Clearing streaming message', { sessionId });

    setStreamingMessages((prev) => {
      const next = new Map(prev);
      next.delete(sessionId);
      return next;
    });
  }, []);

  const {
    isCompacting,
    isAwaitingCompact,
    getCompactedRange,
    clearSessionState,
    clearAllCompactState,
    setCompacting,
    setCompactedRange,
    setAwaitingCompact,
  } = useLLMExecutionState();

  // When the context strategy changes, purge all in-memory compact state so
  // stale caches, pending resolvers, and UI badges don't leak across modes.
  useEffect(() => {
    const prev = prevStrategyRef.current;
    const next = settings.contextStrategy;
    if (prev !== next) {
      prevStrategyRef.current = next;
      clearAllCompactState();
      logger.info('Context strategy changed — compact state cleared', {
        from: prev,
        to: next,
      });
    }
  }, [settings.contextStrategy, clearAllCompactState]);

  useLLMListener({
    setCompactingFromEvent: setCompacting,
    setAwaitingCompactForSession: setAwaitingCompact,
  });

  useRustStreamListener({ settingsRef, setStreamingMessages });

  const refreshCompactedRange = useCallback(
    async (sessionId: string) => {
      try {
        const compactContext = await getAgentCompactContext(sessionId);
        if (!compactContext) {
          setCompactedRange(sessionId, undefined);
          return;
        }

        setCompactedRange(sessionId, {
          toId: compactContext.toId,
          summary: compactContext.summary,
          latestIncludedPreview: compactContext.latestIncludedPreview,
          condensedCount: compactContext.condensedCount,
        });
      } catch (error) {
        logger.warn('Failed to refresh compacted range', { sessionId, error });
      }
    },
    [setCompactedRange],
  );

  const llmServiceValue = useMemo<LLMServiceContextValue>(
    () => ({
      clearStreamingMessage,
      isCompacting,
      isAwaitingCompact,
      getCompactedRange,
      refreshCompactedRange,
      clearSessionState,
      clearAllCompactState,
    }),
    [
      clearStreamingMessage,
      isCompacting,
      isAwaitingCompact,
      getCompactedRange,
      refreshCompactedRange,
      clearSessionState,
      clearAllCompactState,
    ],
  );

  return (
    <LLMServiceContext.Provider value={llmServiceValue}>
      <LLMStreamingMessagesContext.Provider value={streamingMessages}>
        {children}
      </LLMStreamingMessagesContext.Provider>
    </LLMServiceContext.Provider>
  );
}
