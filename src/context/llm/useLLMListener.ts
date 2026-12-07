import { useEffect } from 'react';

import { getLogger } from '@/lib/logger';
import { setupCompactStateListener } from './compact-listener';

const logger = getLogger('useLLMListener');
const startupLifecycleLogKeys = new Set<string>();

function logStartupLifecycleOnce(key: string, message: string) {
  if (startupLifecycleLogKeys.has(key)) {
    return;
  }

  startupLifecycleLogKeys.add(key);
  logger.info(message);
}

export function __resetLLMListenerStartupLogStateForTests() {
  startupLifecycleLogKeys.clear();
}

interface UseLLMListenerProps {
  setCompactingFromEvent: (sessionId: string, value: boolean) => void;
  setAwaitingCompactForSession: (sessionId: string, value: boolean) => void;
}

/**
 * Mounts the `llm:compact-state` listener. The backend answers every LLM and
 * compaction request itself, so the frontend only mirrors the compaction state.
 */
export function useLLMListener({
  setCompactingFromEvent,
  setAwaitingCompactForSession,
}: UseLLMListenerProps) {
  useEffect(() => {
    let isMounted = true;
    let unlistenCompactState: (() => void) | undefined;

    const register = async () => {
      try {
        const cleanup = await setupCompactStateListener({
          setCompactingFromEvent,
          setAwaitingCompactForSession,
          isMounted: () => isMounted,
          onRegistered: () => {
            logStartupLifecycleOnce(
              'compact-state-registered',
              'LLM compact state listener registered',
            );
          },
        });
        if (isMounted) {
          unlistenCompactState = cleanup;
        }
      } catch (error) {
        logger.error('Failed to register compact listeners', error);
      }
    };

    void register();

    return () => {
      isMounted = false;
      unlistenCompactState?.();
    };
  }, [setCompactingFromEvent, setAwaitingCompactForSession]);
}
