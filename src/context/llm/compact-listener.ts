import { getLogger } from '@/lib/logger';
import i18n from '@/lib/i18n';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { compactSessionToastId } from './compact-toast-id';

const logger = getLogger('compact-listener');

interface CompactStateEventPayload {
  sessionId: string;
  sessionName?: string;
  compacting: boolean;
  awaitingCompact: boolean;
  phase: 'STARTED' | 'SUCCEEDED' | 'FAILED';
  error?: string;
  /**
   * True when the app goes on with the next recovery step after this failure
   * (#3400). A recovering failure stays quiet; only a final failure (false or
   * absent) reports a toast.
   */
  recovering?: boolean;
}

interface CompactStateListenerOptions {
  setCompactingFromEvent: (sessionId: string, value: boolean) => void;
  setAwaitingCompactForSession: (sessionId: string, value: boolean) => void;
  isMounted: () => boolean;
  onRegistered: () => void;
}
export async function setupCompactStateListener({
  setCompactingFromEvent,
  setAwaitingCompactForSession,
  isMounted,
  onRegistered,
}: CompactStateListenerOptions): Promise<(() => void) | undefined> {
  const unlisten = await listen<CompactStateEventPayload>(
    'llm:compact-state',
    (event) => {
      const {
        sessionId,
        sessionName,
        compacting,
        awaitingCompact,
        phase,
        error,
        recovering,
      } = event.payload;
      const toastId = compactSessionToastId(sessionId);
      const description = sessionName ?? sessionId.slice(0, 8);

      setCompactingFromEvent(sessionId, compacting);
      setAwaitingCompactForSession(sessionId, awaitingCompact);

      // In-flight progress lives in AgentChatStatusBar; avoid an immortal
      // loading toast that Sonner cannot dismiss (type=loading disables close).
      if (phase === 'SUCCEEDED') {
        toast.success(i18n.t('agent.compact.succeeded'), {
          id: toastId,
          description,
          duration: 3000,
        });
      } else if (phase === 'FAILED') {
        // The toast no longer carries the raw error (#3400); keep it in the
        // log for debugging.
        logger.warn('Compaction failed', {
          sessionId,
          sessionName: sessionName ?? null,
          error: error ?? null,
          recovering: recovering ?? false,
        });

        // Backend empty-delta abort: clear compacting flags without alarming toast.
        // Keep in sync with EMPTY_DELTA_NOOP_ERROR in preparation.rs.
        if (error === 'empty_delta_noop') {
          toast.dismiss(toastId);
          return;
        }

        // A failed step the app recovers from is not user news: stay quiet
        // and clear any stale toast (#3400).
        if (recovering) {
          toast.dismiss(toastId);
          return;
        }

        // Final failure: one warning in plain words, session name only.
        toast.warning(i18n.t('agent.compact.failed'), {
          id: toastId,
          description,
          duration: 4000,
        });
      }
    },
  );

  if (!isMounted()) {
    if (typeof unlisten === 'function') unlisten();
    return undefined;
  }

  onRegistered();
  return () => {
    if (typeof unlisten === 'function') unlisten();
    logger.info('LLM compact state listener cleaned up');
  };
}
