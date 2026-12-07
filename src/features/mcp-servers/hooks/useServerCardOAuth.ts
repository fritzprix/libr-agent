import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import type { MCPServerEntity } from '@/models/chat';
import {
  cancelOAuthFlow,
  hasOAuthToken,
  isOAuthFlowActive,
  revokeOAuthToken,
  startOAuthFlow,
  takeOAuthFlowLastOutcome,
} from '@/lib/backend';
import { safeInvoke } from '@/lib/backend/core';
import {
  applyBackendFlowOutcome,
  beginAuthFlow,
  ensureOAuthFlowEndedListener,
  getAuthFlow,
  subscribeToAuthFlow,
  type AuthFlowRecord,
} from '../authFlowStore';

/**
 * Machine-readable prefixes emitted by the backend OAuth flow (#3040 G1.6).
 * The card classifies the outcome by these prefixes, never by matching
 * human-readable text: a provider denial whose description happens to read
 * "The user cancelled the request" must stay a provider error.
 */
const AUTH_ERROR_PREFIX_CANCELLED = 'AUTH_CANCELLED:';
const AUTH_ERROR_PREFIX_TIMEOUT = 'AUTH_TIMEOUT:';

interface AuthNotice {
  kind: 'cancelled' | 'timedOut' | 'providerError';
  /** Human-readable cause shown on the card (#3040 G1.6). */
  message: string;
}

function classifyAuthFailure(message: string): AuthNotice {
  if (message.startsWith(AUTH_ERROR_PREFIX_CANCELLED)) {
    return { kind: 'cancelled', message: stripAuthPrefix(message) };
  }
  if (message.startsWith(AUTH_ERROR_PREFIX_TIMEOUT)) {
    return { kind: 'timedOut', message: stripAuthPrefix(message) };
  }
  return { kind: 'providerError', message };
}

function stripAuthPrefix(message: string): string {
  const separator = message.indexOf(':');
  return separator === -1 ? message : message.slice(separator + 1).trim();
}

export function useServerCardOAuth(
  server: Pick<MCPServerEntity, 'id' | 'authentication'>,
  onRevalidate?: () => void,
) {
  const { t } = useTranslation('common');
  const [hasToken, setHasToken] = useState<boolean>(false);
  const [isAuthorizing, setIsAuthorizing] = useState<boolean>(false);
  const [authNotice, setAuthNotice] = useState<AuthNotice | null>(null);
  // Identity of the flow record whose outcome has already been applied to
  // this card, so a settled outcome is never applied twice.
  const appliedRecordRef = useRef<AuthFlowRecord | null>(null);
  // True only while this card is waiting on a backend-held flow (#3040 G4.1).
  // Cold remounts must not replay a stored success/error.
  const waitingForBackendFlowRef = useRef(false);
  const onRevalidateRef = useRef(onRevalidate);
  onRevalidateRef.current = onRevalidate;

  const authType = server.authentication?.type;

  useEffect(() => {
    if (authType !== 'oauth2.1') return;
    let cancelled = false;
    // Cards without a local promise learn endings from the backend emit
    // (and a takeable last outcome only while waiting) (#3040 G3.1 / G4.1).
    ensureOAuthFlowEndedListener();
    hasOAuthToken(server.id)
      .then((value) => {
        if (!cancelled) setHasToken(value);
      })
      .catch(() => {
        if (!cancelled) setHasToken(false);
      });

    // Sync from the flow store first (flows started in this app session,
    // including ones begun by a card that has since unmounted, #3040 G2.2),
    // then fall back to the backend's single-flight slot (flows still
    // running across an app reload, #3040 G1.5).
    const applySettledOutcome = (record: AuthFlowRecord) => {
      if (appliedRecordRef.current === record || !record.settled) return;
      appliedRecordRef.current = record;
      waitingForBackendFlowRef.current = false;
      if (record.settled.kind === 'success') {
        setAuthNotice(null);
        // Connected state always comes from the keychain (#3040 G4.1).
        void hasOAuthToken(server.id)
          .then((value) => {
            if (!cancelled) setHasToken(value);
          })
          .catch(() => {
            if (!cancelled) setHasToken(false);
          });
        // The flow store runs the single probe per settle even with no
        // card mounted (#3068 G2.1); revalidate after that verification
        // attempt, whether it succeeded or was logged as failed.
        void record.verified.finally(() => {
          if (!cancelled) onRevalidateRef.current?.();
        });
      } else {
        setAuthNotice(classifyAuthFailure(record.settled.message));
      }
    };

    const sync = () => {
      const record = getAuthFlow(server.id);
      if (record && record.settled === null) {
        setIsAuthorizing(true);
        return;
      }
      if (record && record.settled) {
        applySettledOutcome(record);
        setIsAuthorizing(false);
        return;
      }
      isOAuthFlowActive(server.id)
        .then(async (backendActive) => {
          if (cancelled) return;
          // A flow may have started in the store while this check was in
          // flight; never override it with a stale answer.
          if (getAuthFlow(server.id) !== null) return;
          if (backendActive) {
            waitingForBackendFlowRef.current = true;
            setIsAuthorizing(true);
            return;
          }
          setIsAuthorizing(false);
          // Only a card that was waiting may take the last outcome (#3040 G4.1).
          if (!waitingForBackendFlowRef.current) return;
          try {
            const last = await takeOAuthFlowLastOutcome(server.id);
            if (cancelled || getAuthFlow(server.id) !== null) return;
            if (!last) {
              waitingForBackendFlowRef.current = false;
              return;
            }
            applyBackendFlowOutcome(last);
          } catch {
            // Backend unreachable: keep waiting until the emit arrives.
          }
        })
        .catch(() => {
          if (!cancelled) setIsAuthorizing(false);
        });
    };

    waitingForBackendFlowRef.current = false;
    const unsubscribe = subscribeToAuthFlow(server.id, sync);
    sync();
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, [server.id, authType]);

  const authNoticeText = useCallback(
    (notice: AuthNotice): string => {
      switch (notice.kind) {
        case 'cancelled':
          return t(
            'mcpServer.toasts.authCancelled',
            'Authorization cancelled.',
          );
        case 'timedOut':
          return t(
            'mcpServer.toasts.authTimedOut',
            'Authorization timed out. Try Authorize again.',
          );
        default:
          return t('mcpServer.toasts.authFailed', {
            error: notice.message,
            defaultValue: 'Authorization failed: {{error}}',
          });
      }
    },
    [t],
  );

  const handleAuthorize = useCallback(async () => {
    if (!server.authentication) return;
    const authentication = server.authentication;
    setAuthNotice(null);
    const { record, started } = beginAuthFlow(server.id, async () => {
      try {
        await startOAuthFlow(server.id, authentication);
        return { kind: 'success' as const };
      } catch (error) {
        return {
          kind: 'failure' as const,
          message: error instanceof Error ? error.message : String(error),
        };
      }
    });
    setIsAuthorizing(true);
    const outcome = await record.promise;
    if (!started) return;
    // Only the initiating card reports toasts (#3040 G2.2); the probe and
    // revalidation happen once per settle in the subscription path
    // (`applySettledOutcome`) for every card, including this one (#3068 G1.2).
    if (outcome.kind === 'success') {
      toast.success(
        t('mcpServer.toasts.authSuccess', 'Successfully authenticated!'),
      );
    } else {
      const notice = classifyAuthFailure(outcome.message);
      const label = authNoticeText(notice);
      if (notice.kind === 'cancelled') toast.message(label);
      else toast.error(label);
    }
  }, [server.id, server.authentication, t, authNoticeText]);

  const handleCancelAuthorize = useCallback(async () => {
    try {
      await cancelOAuthFlow(server.id);
      if (getAuthFlow(server.id) === null) {
        // A card remounted onto a backend-held flow has no local promise to
        // resolve after cancel — sync the card itself (#3040 G1.5).
        setIsAuthorizing(false);
        setAuthNotice({
          kind: 'cancelled',
          message: t(
            'mcpServer.toasts.authCancelled',
            'Authorization cancelled.',
          ),
        });
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      toast.error(
        t('mcpServer.toasts.authCancelFailed', {
          error: msg,
          defaultValue: 'Could not cancel: {{error}}',
        }),
      );
      // Refused / failed cancel: this card is waiting. Take the terminal
      // outcome if the flow already ended (#3040 G3.1 / G4.1).
      waitingForBackendFlowRef.current = true;
      try {
        const last = await takeOAuthFlowLastOutcome(server.id);
        if (last && getAuthFlow(server.id) === null) {
          applyBackendFlowOutcome(last);
        }
      } catch {
        // Keep spinner until the emit arrives.
      }
    }
  }, [server.id, t]);

  const handleDisconnect = useCallback(async () => {
    try {
      await revokeOAuthToken(server.id);
      setHasToken(false);
      toast.success(
        t('mcpServer.toasts.disconnectSuccess', 'Successfully disconnected.'),
      );
      // Probe to reset status to connection failed/AuthRequired
      await safeInvoke('probe_mcp_server', { serverId: server.id });
      if (onRevalidate) onRevalidate();
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      toast.error(
        t('mcpServer.toasts.disconnectFailed', `Disconnect failed: ${msg}`),
      );
    }
  }, [server.id, t, onRevalidate]);

  return {
    hasToken,
    isAuthorizing,
    authNotice,
    authNoticeText,
    handleAuthorize,
    handleCancelAuthorize,
    handleDisconnect,
  };
}
