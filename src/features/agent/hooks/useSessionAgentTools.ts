import { useMemo } from 'react';

import { useAgentSessionState } from '@/context/AgentSessionContext';
import {
  buildMcpToolsDiscoveryRevision,
  buildToolOverrideKey,
  useAgentTools,
} from '@/hooks/use-agent-tools';

/**
 * Session-scoped agent tools with discovery-revision cache invalidation.
 *
 * Builds the SWR key revision from live MCP runtime servers + proxy ready +
 * the session's tool override (#3522) so callers do not each reimplement
 * `buildMcpToolsDiscoveryRevision`.
 */
export function useSessionAgentTools() {
  const { session, isProxyReady, runtimeState } = useAgentSessionState();

  const toolOverrideKey = buildToolOverrideKey(session?.toolConfigOverride);

  const discoveryRevision = useMemo(
    () =>
      buildMcpToolsDiscoveryRevision(
        runtimeState.servers.map((server) => ({
          name: server.name,
          status: server.status,
          toolCount: server.toolCount,
        })),
        isProxyReady,
        toolOverrideKey,
      ),
    [isProxyReady, runtimeState.servers, toolOverrideKey],
  );

  return useAgentTools(session?.id, { discoveryRevision });
}
