import type { MessageError } from '@/models/chat';
import type { AgentRuntimeError } from '@/models/agent-ipc';
import { getAgentSessionMetadata } from '@/lib/backend/agent-commands';
import { normalizeExecutionMode } from '@/lib/session-metadata';
import { getLogger } from '@/lib/logger';
import type { useAgentSessionState } from './useAgentSessionState';

const logger = getLogger('AgentSessionSync');

export function buildMessageError(
  error: string | AgentRuntimeError,
  fallbackType: MessageError['type'] = 'AI_SERVICE_ERROR',
): MessageError {
  if (typeof error !== 'string') {
    return error;
  }

  return {
    type: fallbackType,
    displayMessage: error,
    recoverable: true,
    details: {
      originalError: error,
      timestamp: new Date().toISOString(),
    },
  };
}

export async function syncSessionMetadataFromBackend(
  sessionId: string,
  setters: ReturnType<typeof useAgentSessionState>['setters'],
): Promise<void> {
  try {
    const metadata = await getAgentSessionMetadata(sessionId);
    if (!metadata) {
      return;
    }

    const executionMode = normalizeExecutionMode(metadata.executionMode);
    const toolConfigOverride = metadata.toolConfigOverride ?? null;

    setters.applyExecutionMode(executionMode);
    setters.setSession((previous) =>
      previous
        ? {
            ...previous,
            name: metadata.name,
            status: metadata.status,
            executionMode,
            // #3522: the override changes while the session is open (the agent
            // calls `tool__selectTools`, or the user resets), and every
            // `resourceUpdated` event lands here — this whitelist is the only
            // path that can clear or set the badge on a live session.
            toolConfigOverride,
            toolOverrideActive: toolConfigOverride != null,
          }
        : previous,
    );
  } catch (error) {
    logger.error('Failed to sync session metadata from backend', error);
  }
}
