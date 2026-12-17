import type { AgentOpenSessionResponse } from '@/models/agent-ipc';

/** In-memory LRU of last-open payloads. Keep-alive holds 3 providers; this
 * covers a few extra hops so a remount can paint before openAgentSession. */
export const MAX_CACHED_SESSIONS = 8;

const cache = new Map<string, AgentOpenSessionResponse>();

function touch(sessionId: string, response: AgentOpenSessionResponse): void {
  cache.delete(sessionId);
  cache.set(sessionId, response);
  while (cache.size > MAX_CACHED_SESSIONS) {
    const oldestKey = cache.keys().next().value;
    if (oldestKey === undefined) {
      break;
    }
    cache.delete(oldestKey);
  }
}

/** Last successful open payload for a session (LRU, in-memory only). */
export function getOpenSessionView(
  sessionId: string,
): AgentOpenSessionResponse | undefined {
  const cached = cache.get(sessionId);
  if (!cached) {
    return undefined;
  }
  // Refresh LRU order on read so recently revisited sessions stay warm.
  touch(sessionId, cached);
  return cached;
}

export function putOpenSessionView(
  sessionId: string,
  response: AgentOpenSessionResponse,
): void {
  touch(sessionId, response);
}

/** Moves a cached open view to a new session status in place, so switching
 * back paints the status the session is really in instead of a stale snapshot
 * (#3549). The stored error guide only belongs to an `error` session. */
export function syncOpenSessionViewStatus(
  sessionId: string,
  status: AgentOpenSessionResponse['session']['status'],
): void {
  const cached = cache.get(sessionId);
  if (!cached) {
    return;
  }
  // Map.set on an existing key keeps the LRU insertion order.
  cache.set(sessionId, {
    ...cached,
    session: { ...cached.session, status },
    lastError: status === 'error' ? cached.lastError : null,
  });
}

export function invalidateOpenSessionView(sessionId: string): void {
  cache.delete(sessionId);
}

export function clearOpenSessionViewCache(): void {
  cache.clear();
}

export function isWarmOpenSessionView(
  response: AgentOpenSessionResponse,
): boolean {
  return (
    response.runtimeState.proxy.ready &&
    response.runtimeState.phase !== 'failed' &&
    response.runtimeState.phase !== 'hydrating' &&
    response.runtimeState.phase !== 'not_started'
  );
}
