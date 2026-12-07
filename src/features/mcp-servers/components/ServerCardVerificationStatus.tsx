import { useCallback, useEffect, useState } from 'react';
import { CheckCircle2, Loader2, XCircle } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import type { MCPServerEntity } from '@/models/chat';
import { Button } from '@/components/ui';
import { listAssistants } from '@/lib/backend/assistants';
import { safeInvoke } from '@/lib/backend/core';
import { toast } from 'sonner';
import { getLogger } from '@/lib/logger';
import {
  humanizeVerificationError,
  pendingVerificationHint,
} from '../utils/verification-feedback';

const logger = getLogger('ServerCard');

export function ServerCardVerificationStatus({
  server,
  serverName,
  onRevalidate,
}: {
  server: MCPServerEntity;
  serverName: string;
  onRevalidate?: () => void;
}) {
  const { t } = useTranslation('common');
  const navigate = useNavigate();
  const verificationStatus = server.verificationStatus;
  const humanizedError = humanizeVerificationError(
    server.lastVerificationError,
  );
  const [isRetryingVerify, setIsRetryingVerify] = useState(false);
  const [pendingElapsedSec, setPendingElapsedSec] = useState(0);
  const [isOpeningWizard, setIsOpeningWizard] = useState(false);

  useEffect(() => {
    if (verificationStatus !== 'pending') {
      setPendingElapsedSec(0);
      return;
    }
    setPendingElapsedSec(0);
    const startedAt = Date.now();
    const timer = window.setInterval(() => {
      setPendingElapsedSec(Math.floor((Date.now() - startedAt) / 1000));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [verificationStatus, server.id]);

  const handleRetryVerify = useCallback(async () => {
    setIsRetryingVerify(true);
    try {
      await safeInvoke('probe_mcp_server', { serverId: server.id });
      toast.success(
        t('mcpServer.toasts.reverifySuccess', 'Connection verified'),
      );
      onRevalidate?.();
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      toast.error(
        t('mcpServer.toasts.reverifyFailed', {
          error: msg,
          defaultValue: 'Verification failed: {{error}}',
        }),
      );
      onRevalidate?.();
    } finally {
      setIsRetryingVerify(false);
    }
  }, [server.id, t, onRevalidate]);

  const handleOpenAppWizard = useCallback(async () => {
    setIsOpeningWizard(true);
    try {
      const assistants = await listAssistants();
      const wizard = assistants.find(
        (assistant) => assistant.name === 'App Wizard',
      );
      if (wizard) {
        navigate(`/agent/draft?assistantId=${encodeURIComponent(wizard.id)}`);
        return;
      }
      navigate('/agent');
      toast.message(
        t(
          'mcpServer.toasts.appWizardFallback',
          'Open App Wizard from Chat and ask it to install Node.js / uv.',
        ),
      );
    } catch (error) {
      logger.error('Failed to open App Wizard', error);
      navigate('/agent');
      toast.error(
        t(
          'mcpServer.toasts.appWizardOpenFailed',
          'Could not open App Wizard. Go to Chat and select App Wizard.',
        ),
      );
    } finally {
      setIsOpeningWizard(false);
    }
  }, [navigate, t]);

  return (
    <>
      {verificationStatus === 'pending' && (
        <div className="space-y-1">
          <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
            <Loader2 className="w-3 h-3 animate-spin" />
            {t('mcpServer.verifying', 'Verifying...')}
            {pendingElapsedSec > 0 ? (
              <span className="tabular-nums text-muted-foreground/80">
                ({pendingElapsedSec}s)
              </span>
            ) : null}
          </span>
          <p className="text-xs text-muted-foreground">
            {pendingVerificationHint(pendingElapsedSec)}
          </p>
        </div>
      )}
      {verificationStatus === 'success' && (
        <span className="inline-flex items-center gap-1 text-xs text-emerald-600 dark:text-emerald-400 font-medium">
          <CheckCircle2 className="w-3.5 h-3.5" />
          {server.toolCount !== undefined && server.toolCount !== null
            ? t('mcpServer.verifiedWithCount', {
                count: server.toolCount,
                defaultValue: '{{count}} tools verified',
              })
            : t('mcpServer.verified', 'Verified')}
        </span>
      )}
      {verificationStatus === 'error' && (
        <div className="space-y-1">
          {/* Retry belongs next to the failed status line, not in the
                        action row, so every card keeps the same Tools / Edit /
                        Delete slots (#3000 G3.2). */}
          {/* Same rule as the auth row: text truncates, Retry
                        stays fully visible (#3000 G1.3). */}
          <div className="flex items-center gap-2">
            <span className="inline-flex min-w-0 items-center gap-1 text-xs text-destructive font-medium">
              <XCircle className="w-3.5 h-3.5 shrink-0" />
              <span
                className="truncate"
                title={t('mcpServer.verificationFailed', 'Connection failed')}
              >
                {t('mcpServer.verificationFailed', 'Connection failed')}
              </span>
            </span>
            <Button
              variant="outline"
              size="sm"
              disabled={isRetryingVerify}
              onClick={() => void handleRetryVerify()}
              className="h-6 shrink-0 px-2 text-xs"
              aria-label={t('mcpServer.retryVerify', {
                name: serverName,
                defaultValue: 'Retry verification for {{name}}',
              })}
            >
              {isRetryingVerify ? (
                <Loader2 className="h-3 w-3 mr-1 animate-spin" />
              ) : null}
              {t('mcpServer.retryVerifyShort', 'Retry')}
            </Button>
          </div>
          {humanizedError ? (
            <>
              <p
                className="text-xs text-destructive/90 break-words"
                title={humanizedError.raw}
              >
                {humanizedError.summary}
              </p>
              {humanizedError.guidance ? (
                <p className="text-xs text-muted-foreground break-words">
                  {humanizedError.guidance}
                </p>
              ) : null}
              {humanizedError.runtime ? (
                <Button
                  type="button"
                  variant="link"
                  size="sm"
                  className="h-auto p-0 text-xs"
                  disabled={isOpeningWizard}
                  onClick={() => void handleOpenAppWizard()}
                >
                  {isOpeningWizard ? (
                    <Loader2 className="h-3 w-3 mr-1 animate-spin" />
                  ) : null}
                  {t('mcpServer.openAppWizard', 'Open App Wizard')}
                </Button>
              ) : null}
            </>
          ) : server.lastVerificationError ? (
            <p
              className="text-xs text-destructive/90 break-words"
              title={server.lastVerificationError}
            >
              {server.lastVerificationError}
            </p>
          ) : null}
        </div>
      )}
      {/* Only show "not verified" when no active verification and no tool count */}
      {!verificationStatus &&
        server.toolCount !== undefined &&
        server.toolCount !== null && (
          <p className="text-xs text-muted-foreground">
            {t('mcpServer.toolsAvailable', {
              count: server.toolCount,
              defaultValue: '{{count}} tools',
            })}
          </p>
        )}
      {!verificationStatus &&
        (server.toolCount === undefined || server.toolCount === null) && (
          <p className="text-xs text-muted-foreground italic">
            {t(
              'mcpServer.toolCountUnknown',
              'Tool count unknown (not yet verified)',
            )}
          </p>
        )}
    </>
  );
}
