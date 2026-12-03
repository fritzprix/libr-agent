import useSWR from 'swr';
import { getLogger } from '@/lib/logger';
import { listSessionPlugins } from '@/lib/backend/skills';
import type { SessionPluginsOverview } from '@/types/skills';

const logger = getLogger('useSessionPlugins');

const SESSION_PLUGINS_KEY = 'session-plugins';

/** SWR key filter matching every `useSessionPlugins` cache entry. */
export function isSessionPluginsKey(key: unknown): boolean {
  return Array.isArray(key) && key[0] === SESSION_PLUGINS_KEY;
}

/** Active (global + session) plugins and the install history of a session. */
export function useSessionPlugins(sessionId: string | undefined) {
  const { data, error, isLoading, mutate } = useSWR<
    SessionPluginsOverview,
    Error
  >(
    sessionId ? ([SESSION_PLUGINS_KEY, sessionId] as const) : null,
    (key: readonly [typeof SESSION_PLUGINS_KEY, string]) =>
      listSessionPlugins(key[1]),
    {
      onError: (fetchError) =>
        logger.warn('Failed to load session plugins', fetchError),
    },
  );

  return { overview: data, isLoading, error, refresh: mutate };
}
