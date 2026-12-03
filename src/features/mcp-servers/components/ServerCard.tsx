import React, { useState } from 'react';
import { ServerCardVerificationStatus } from './ServerCardVerificationStatus';
import { useServerCardOAuth } from '../hooks/useServerCardOAuth';
import {
  Server,
  Loader2,
  Wrench,
  ShieldCheck,
  ShieldAlert,
} from 'lucide-react';
import { useTranslation } from 'react-i18next';
import { MCPServerEntity } from '@/models/chat';
import {
  Button,
  Card,
  CardHeader,
  CardTitle,
  CardContent,
  Badge,
} from '@/components/ui';
import { Switch } from '@/components/ui/switch';
import LoadingSpinner from '@/components/ui/LoadingSpinner';
import { ServerToolsModal } from './ServerToolsModal';
import { getTransportEndpointLabel } from '../utils/transport-display';

interface ServerCardProps {
  server: MCPServerEntity;
  onEdit: (server: MCPServerEntity) => void;
  onDelete: (server: MCPServerEntity) => void;
  onToggleActive: (server: MCPServerEntity, checked: boolean) => void;
  isToggling?: boolean;
  onRevalidate?: () => void;
}

export const ServerCard = React.memo(
  ({
    server,
    onEdit,
    onDelete,
    onToggleActive,
    isToggling,
    onRevalidate,
  }: ServerCardProps) => {
    const { t } = useTranslation('common');
    const serverName = server.name || t('mcpServer.unnamed', 'Unnamed Server');
    const [isToolsOpen, setIsToolsOpen] = useState(false);
    const verificationStatus = server.verificationStatus;
    const {
      hasToken,
      isAuthorizing,
      authNotice,
      authNoticeText,
      handleAuthorize,
      handleCancelAuthorize,
      handleDisconnect,
    } = useServerCardOAuth(server, onRevalidate);

    const transportEndpoint = getTransportEndpointLabel(
      server.transport,
      server.metadata,
    );

    return (
      <Card className="relative flex h-full flex-col overflow-hidden">
        {/* Verification progress bar - animating shimmer when pending */}
        {verificationStatus === 'pending' && (
          <div className="absolute top-0 left-0 right-0 h-0.5 overflow-hidden">
            <div className="h-full w-1/2 bg-primary/60 rounded-full animate-[slide_1.2s_ease-in-out_infinite]" />
          </div>
        )}
        {verificationStatus === 'success' && (
          <div className="absolute top-0 left-0 right-0 h-0.5 bg-emerald-500/70" />
        )}
        {verificationStatus === 'error' && (
          <div className="absolute top-0 left-0 right-0 h-0.5 bg-destructive/70" />
        )}
        <CardHeader className="flex flex-row items-start justify-between gap-2 space-y-0 pb-2">
          <div className="flex min-w-0 flex-1 items-start gap-3">
            {/* Server logo */}
            <div className="w-8 h-8 rounded-md overflow-hidden flex-shrink-0 mt-0.5 border border-border/50">
              {server.metadata?.logo ? (
                /* ⚡ Bolt: Added lazy loading and async decoding to prevent eager loading of background images */
                <img
                  src={server.metadata.logo}
                  alt={serverName}
                  loading="lazy"
                  decoding="async"
                  className="w-full h-full object-contain"
                  onError={(e) => {
                    (e.currentTarget as HTMLImageElement).style.display =
                      'none';
                    (
                      e.currentTarget.nextElementSibling as HTMLElement | null
                    )?.classList.remove('hidden');
                  }}
                />
              ) : null}
              <div
                className={`w-full h-full bg-muted flex items-center justify-center ${server.metadata?.logo ? 'hidden' : ''}`}
              >
                <Server className="w-4 h-4 text-muted-foreground" />
              </div>
            </div>
            <div className="min-w-0 flex-1">
              <CardTitle className="text-base break-words">
                {serverName}
                {server.pluginSource ? (
                  <Badge
                    variant="secondary"
                    className="ml-2 align-middle"
                    title={t(
                      'mcpServer.pluginOwnedHint',
                      'Installed by a plugin. Edit and delete are disabled; uninstall the plugin to remove it.',
                    )}
                  >
                    {t('mcpServer.pluginOwned', 'Plugin')}
                  </Badge>
                ) : null}
              </CardTitle>
              <p className="text-sm text-muted-foreground mt-1 break-words">
                {server.metadata?.description ||
                  t('mcpServer.noDescription', 'No description')}
              </p>
              <p className="text-xs text-muted-foreground mt-1 break-all">
                {t('mcpServer.transport', 'Transport')}: {server.transport.type}
                {transportEndpoint ? ` • ${transportEndpoint}` : ''}
              </p>
              {/* Tool count / verification status — mutually exclusive display */}
              <div className="mt-1 flex flex-col gap-1">
                {server.authentication?.type === 'oauth2.1' && (
                  <div className="flex items-center gap-2">
                    {/* No flex-wrap: the status text truncates so the
                        Authorize / Disconnect button never wraps or clips
                        at narrow card widths (#3000 G1.1/G1.2). */}
                    <span
                      className={`inline-flex min-w-0 items-center gap-1 text-xs font-semibold ${hasToken ? 'text-blue-600 dark:text-blue-400' : 'text-amber-600 dark:text-amber-500'}`}
                    >
                      {hasToken ? (
                        <>
                          <ShieldCheck className="w-3.5 h-3.5 shrink-0" />
                          <span
                            className="truncate"
                            title={t(
                              'mcpServer.authorizedStatus',
                              'Authorized',
                            )}
                          >
                            {t('mcpServer.authorizedStatus', 'Authorized')}
                          </span>
                        </>
                      ) : (
                        <>
                          <ShieldAlert className="w-3.5 h-3.5 shrink-0 text-amber-500" />
                          <span
                            className="truncate"
                            title={t(
                              'mcpServer.unauthorizedStatus',
                              'Authorization Required',
                            )}
                          >
                            {t(
                              'mcpServer.unauthorizedStatus',
                              'Authorization Required',
                            )}
                          </span>
                        </>
                      )}
                    </span>
                    {hasToken ? (
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={handleDisconnect}
                        data-testid="oauth-disconnect"
                        className="h-6 shrink-0 px-2 text-xs text-amber-600 hover:text-amber-700 border-amber-200 hover:bg-amber-50 dark:hover:bg-amber-950/20"
                      >
                        {t('mcpServer.disconnect', 'Disconnect')}
                      </Button>
                    ) : isAuthorizing ? (
                      /* The wait is cancellable end-to-end (#3040): the
                         button flips to Cancel while the flow runs. */
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={handleCancelAuthorize}
                        data-testid="oauth-cancel"
                        className="h-6 shrink-0 px-2 text-xs"
                      >
                        <Loader2 className="h-3 w-3 mr-1 animate-spin" />
                        {t('mcpServer.cancelAuthorize', 'Cancel')}
                      </Button>
                    ) : (
                      <Button
                        variant="default"
                        size="sm"
                        onClick={handleAuthorize}
                        data-testid="oauth-authorize"
                        className="h-6 shrink-0 px-2 text-xs bg-blue-600 hover:bg-blue-700 text-white font-semibold"
                      >
                        {t('mcpServer.authorize', 'Authorize')}
                      </Button>
                    )}
                  </div>
                )}
                <ServerCardVerificationStatus
                  server={server}
                  serverName={serverName}
                  onRevalidate={onRevalidate}
                />
              </div>
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-2">
            <div className="flex flex-col items-end gap-1">
              <div className="flex items-center gap-1">
                {isToggling && <LoadingSpinner size="sm" />}
                <span className="text-xs text-muted-foreground">
                  {t('mcpServer.active', 'Active')}
                </span>
              </div>
              <Switch
                checked={server.isActive}
                onCheckedChange={(checked) => onToggleActive(server, checked)}
                disabled={isToggling}
                aria-label={t('mcpServer.toggleActive', {
                  name: serverName,
                  defaultValue: 'Toggle active state for {{name}}',
                })}
              />
            </div>
          </div>
        </CardHeader>
        <CardContent className="mt-auto">
          {authNotice && (
            <div
              data-testid="oauth-result"
              role="status"
              className={
                authNotice.kind === 'cancelled'
                  ? 'mb-3 rounded-md border border-neutral-300 bg-neutral-50 px-3 py-2 text-xs text-neutral-700 dark:border-neutral-700 dark:bg-neutral-900 dark:text-neutral-300'
                  : 'mb-3 rounded-md border border-amber-300 bg-amber-50 px-3 py-2 text-xs text-amber-800 dark:border-amber-700 dark:bg-amber-950/30 dark:text-amber-200'
              }
            >
              {authNoticeText(authNotice)}
            </div>
          )}
          <div className="flex w-full items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              {/* Every card shows Tools / Edit / Delete in the same slots
                  (#3000 G3.1); Tools is disabled when there are no tools. */}
              <Button
                variant="outline"
                size="sm"
                disabled={!server.toolCount}
                title={
                  server.toolCount
                    ? undefined
                    : t(
                        'mcpServer.toolCountUnknown',
                        'Tool count unknown (not yet verified)',
                      )
                }
                onClick={() => setIsToolsOpen(true)}
                aria-label={t('mcpServer.browseTools', {
                  name: serverName,
                  defaultValue: 'Browse tools for {{name}}',
                })}
              >
                <Wrench className="h-3 w-3 mr-1" />
                {t('mcpServer.tools', 'Tools')}
              </Button>
              <Button
                variant="outline"
                size="sm"
                disabled={Boolean(server.pluginSource)}
                onClick={() => onEdit(server)}
                title={
                  server.pluginSource
                    ? t(
                        'mcpServer.pluginOwnedHint',
                        'Installed by a plugin. Edit and delete are disabled; uninstall the plugin to remove it.',
                      )
                    : undefined
                }
                aria-label={t('mcpServer.editServer', {
                  name: serverName,
                  defaultValue: 'Edit {{name}}',
                })}
              >
                {t('mcpServer.edit', 'Edit')}
              </Button>
            </div>
            <Button
              variant="destructive"
              size="sm"
              className="shrink-0"
              disabled={Boolean(server.pluginSource)}
              onClick={() => onDelete(server)}
              title={
                server.pluginSource
                  ? t(
                      'mcpServer.pluginOwnedHint',
                      'Installed by a plugin. Edit and delete are disabled; uninstall the plugin to remove it.',
                    )
                  : undefined
              }
              aria-label={t('mcpServer.deleteServer', {
                name: serverName,
                defaultValue: 'Delete {{name}}',
              })}
            >
              {t('mcpServer.delete', 'Delete')}
            </Button>
          </div>
        </CardContent>
        <ServerToolsModal
          serverId={server.id}
          serverName={serverName}
          isOpen={isToolsOpen}
          onClose={() => setIsToolsOpen(false)}
        />
      </Card>
    );
  },
  (prev, next) => {
    return (
      prev.server.id === next.server.id &&
      prev.server.name === next.server.name &&
      prev.server.isActive === next.server.isActive &&
      prev.server.toolCount === next.server.toolCount &&
      prev.server.verificationStatus === next.server.verificationStatus &&
      prev.server.lastVerificationError === next.server.lastVerificationError &&
      prev.server.updatedAt?.getTime() === next.server.updatedAt?.getTime() &&
      prev.isToggling === next.isToggling &&
      prev.onEdit === next.onEdit &&
      prev.onDelete === next.onDelete &&
      prev.onToggleActive === next.onToggleActive &&
      prev.onRevalidate === next.onRevalidate
    );
  },
);

ServerCard.displayName = 'ServerCard';
