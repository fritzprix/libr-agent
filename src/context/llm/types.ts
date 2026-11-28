import type { StreamingPhase } from '@/models/chat';
import type { CompletionCancelRequest } from '@/models/agent-ipc';

export function isWorkflowCancelledError(error: unknown): boolean {
  const orphanedUiToolResultMessage =
    'UI tool result orphaned (workflow inactive)';

  if (typeof error === 'string') {
    return (
      error === 'Workflow was cancelled' ||
      error === 'LLM response superseded' ||
      error === orphanedUiToolResultMessage
    );
  }

  if (error == null || typeof error !== 'object') {
    return false;
  }

  const e = error as Record<string, unknown>;
  return (
    e['message'] === 'Workflow was cancelled' ||
    e['message'] === 'LLM response superseded' ||
    e['message'] === orphanedUiToolResultMessage ||
    e['displayMessage'] === 'Workflow was cancelled' ||
    e['displayMessage'] === 'LLM response superseded' ||
    e['displayMessage'] === orphanedUiToolResultMessage
  );
}

export type { CompletionCancelRequest };

export interface CompactedRange {
  toId: string;
  summary?: string;
  latestIncludedPreview?: string;
  condensedCount?: number;
}

/**
 * Re-export StreamingPhase from models/chat for convenience of LLM context consumers
 */
export type { StreamingPhase };

/**
 * Context value for LLM Service Provider
 */
export interface LLMServiceContextValue {
  /**
   * Clear streaming message for a session
   * Called by AgentChatContext after persisting to message stack
   */
  clearStreamingMessage: (sessionId: string) => void;

  /**
   * Release all in-memory compaction state for a deleted session.
   * Call this whenever a session is permanently removed.
   */
  clearSessionState: (sessionId: string) => void;

  /**
   * Release in-memory compaction state for ALL sessions.
   * Call this when the global context strategy changes (e.g. compact → window)
   * so that stale caches, resolvers, and UI state do not leak across modes.
   */
  clearAllCompactState: () => void;

  /** Returns true if the session is actively running async compaction */
  isCompacting: (sessionId: string) => boolean;

  /** Returns true if the session is blocked waiting for compaction to finish */
  isAwaitingCompact: (sessionId: string) => boolean;

  /** Compacted message range for the session, used to render a compaction event card */
  getCompactedRange: (sessionId: string) => CompactedRange | undefined;

  /** Reload persisted compact-context state for a session into frontend memory. */
  refreshCompactedRange: (sessionId: string) => Promise<void>;
}
