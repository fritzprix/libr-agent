import { safeInvoke } from '@/lib/backend/core';

export function isMcpServerTimeoutError(error: string): boolean {
  const normalized = error.toLowerCase();
  return (
    normalized.includes('timed out') ||
    normalized.includes('timeout') ||
    normalized.includes('wait budget')
  );
}

/**
 * Retry every failed MCP server of a session with one backend call each.
 * Shared by the status-bar Retry control and the merged failure toast so both
 * retry the same set of servers the same way. A rejected call propagates to
 * the caller, which decides how to surface it.
 */
export async function retryFailedMcpServers(
  sessionId: string,
  serverNames: readonly string[],
): Promise<void> {
  await Promise.all(
    serverNames.map((serverName) =>
      safeInvoke('retry_session_mcp_server', { sessionId, serverName }),
    ),
  );
}
