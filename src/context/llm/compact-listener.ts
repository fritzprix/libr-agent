import { getLogger } from '@/lib/logger';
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
      } = event.payload;
      const toastId = compactSessionToastId(sessionId);
      const description = sessionName ?? sessionId.slice(0, 8);

      setCompactingFromEvent(sessionId, compacting);
      setAwaitingCompactForSession(sessionId, awaitingCompact);

      // In-flight progress lives in AgentChatStatusBar; avoid an immortal
      // loading toast that Sonner cannot dismiss (type=loading disables close).
      if (phase === 'SUCCEEDED') {
        toast.success(`Context compacted`, {
          id: toastId,
          description,
          duration: 3000,
        });
      } else if (phase === 'FAILED') {
        // Backend empty-delta abort: clear compacting flags without alarming toast.
        // Keep in sync with EMPTY_DELTA_NOOP_ERROR in preparation.rs.
        if (error === 'empty_delta_noop') {
          toast.dismiss(toastId);
          return;
        }
        toast.error(`Compaction failed`, {
          id: toastId,
          description: error ? `${description} - ${error}` : description,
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
