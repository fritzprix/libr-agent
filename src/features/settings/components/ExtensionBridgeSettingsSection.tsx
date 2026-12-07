import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import { Button } from '@/components/ui';
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from '@/components/ui/collapsible';
import {
  getExtensionBridgeStatus,
  type ExtensionBridgeStatus,
} from '@/lib/backend/browser';
import { openExternalUrl } from '@/lib/backend/utils';

type UserFacingState = 'checking' | 'connected' | 'waiting_extension' | 'error';

const CHROME_WEB_STORE_URL =
  'https://chromewebstore.google.com/detail/libragent-browser-bridge/eponcjengahlpkgbaolhemhmckopmfbe';

export function ExtensionBridgeSettingsSection() {
  const { t } = useTranslation('common');
  const [status, setStatus] = useState<ExtensionBridgeStatus | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  const [isManualRefresh, setIsManualRefresh] = useState(false);
  const [advancedOpen, setAdvancedOpen] = useState(false);

  const mountedRef = useRef(true);
  const requestIdRef = useRef(0);
  const manualRequestIdRef = useRef(0);
  const lastToastedErrorRef = useRef<string | null>(null);

  const refresh = useCallback(
    async (options?: { background?: boolean }) => {
      const background = options?.background === true;
      const requestId = ++requestIdRef.current;
      if (!background) {
        manualRequestIdRef.current = requestId;
        setIsManualRefresh(true);
      }
      try {
        const next = await getExtensionBridgeStatus();
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        setStatus(next);
        setErrorMessage(null);
        lastToastedErrorRef.current = null;
      } catch (error) {
        if (!mountedRef.current || requestId !== requestIdRef.current) return;
        const message =
          error instanceof Error
            ? error.message
            : t(
                'settings.system.extensionBridge.statusError',
                'Could not read the Chrome connection status.',
              );
        setErrorMessage(message);
        if (lastToastedErrorRef.current !== message) {
          lastToastedErrorRef.current = message;
          toast.error(
            t(
              'settings.system.extensionBridge.statusErrorTitle',
              'Chrome connection unavailable',
            ),
            { description: message },
          );
        }
      } finally {
        // A later background poll takes a newer request id and never sets
        // isManualRefresh, so the click that did must clear it itself.
        if (mountedRef.current && manualRequestIdRef.current === requestId) {
          manualRequestIdRef.current = 0;
          setIsManualRefresh(false);
        }
      }
    },
    [t],
  );

  useEffect(() => {
    mountedRef.current = true;
    void refresh({ background: true });
    const timer = window.setInterval(() => {
      void refresh({ background: true });
    }, 5000);
    return () => {
      mountedRef.current = false;
      window.clearInterval(timer);
    };
  }, [refresh]);

  const openStore = async () => {
    try {
      await openExternalUrl(CHROME_WEB_STORE_URL);
    } catch {
      window.open(CHROME_WEB_STORE_URL, '_blank', 'noopener,noreferrer');
    }
  };

  const connected = errorMessage === null && status?.connected === true;
  const userState: UserFacingState =
    errorMessage !== null
      ? 'error'
      : status === null
        ? 'checking'
        : connected
          ? 'connected'
          : 'waiting_extension';

  const statusLabel =
    userState === 'checking'
      ? t('settings.system.extensionBridge.checking', 'Checking…')
      : userState === 'error'
        ? t(
            'settings.system.extensionBridge.statusErrorTitle',
            'Chrome connection unavailable',
          )
        : userState === 'connected'
          ? t(
              'settings.system.extensionBridge.connectedHeadline',
              'Connected to your Chrome',
            )
          : t(
              'settings.system.extensionBridge.waitingHeadline',
              'Waiting for the Chrome extension',
            );

  const statusHint =
    userState === 'connected'
      ? t(
          'settings.system.extensionBridge.connectedHint',
          'The agent can use accounts you already signed into in Chrome. The built-in agent browser is still available. If the link drops, LibrAgent reconnects on its own.',
        )
      : userState === 'waiting_extension'
        ? t(
            'settings.system.extensionBridge.waitingHint',
            'Install the extension once and leave it on. Until then, the agent uses only the built-in agent browser.',
          )
        : null;

  const showInstallControls = userState === 'waiting_extension';

  return (
    <div className="space-y-4 max-w-lg">
      <div>
        <h4 className="text-sm font-medium text-foreground">
          {t('settings.system.extensionBridge.title', 'Your Chrome')}
        </h4>
        <p className="mt-1 text-xs text-muted-foreground leading-relaxed">
          {t(
            'settings.system.extensionBridge.description',
            'Optional. Install once so the agent can use sites where you are already signed in with Chrome. LibrAgent reconnects after you restart the app.',
          )}
        </p>
      </div>

      <div className="rounded-xl border border-border/70 bg-muted/20 p-4 space-y-2">
        <p className="text-sm font-medium text-foreground">
          <span
            className={
              userState === 'connected'
                ? 'text-emerald-600 dark:text-emerald-400'
                : userState === 'error'
                  ? 'text-destructive'
                  : 'text-foreground'
            }
          >
            {statusLabel}
          </span>
        </p>
        {userState === 'error' && errorMessage ? (
          <p role="alert" className="text-xs text-destructive leading-relaxed">
            {errorMessage}
          </p>
        ) : null}
        {statusHint ? (
          <p className="text-xs text-muted-foreground leading-relaxed">
            {statusHint}
          </p>
        ) : null}
        {userState === 'waiting_extension' ? (
          <p className="text-xs text-muted-foreground leading-relaxed">
            {t(
              'settings.system.extensionBridge.fallbackNote',
              'Not connected yet. The agent uses the built-in agent browser only.',
            )}
          </p>
        ) : null}
      </div>

      {showInstallControls ? (
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            variant="default"
            className="h-8"
            onClick={() => void openStore()}
          >
            {t(
              'settings.system.extensionBridge.openStore',
              'Install from Chrome Web Store',
            )}
          </Button>
          <Button
            type="button"
            variant="outline"
            className="h-8"
            disabled={isManualRefresh}
            onClick={() => void refresh()}
          >
            {t('settings.system.extensionBridge.refresh', 'Refresh status')}
          </Button>
        </div>
      ) : (
        <div className="flex flex-wrap gap-2">
          <Button
            type="button"
            variant="outline"
            className="h-8"
            disabled={isManualRefresh}
            onClick={() => void refresh()}
          >
            {t('settings.system.extensionBridge.refresh', 'Refresh status')}
          </Button>
        </div>
      )}

      {showInstallControls ? (
        <ol className="list-decimal list-inside space-y-1 text-xs text-muted-foreground leading-relaxed">
          <li>
            {t(
              'settings.system.extensionBridge.installStep1',
              'Install LibrAgent Browser Bridge from the Chrome Web Store (button above).',
            )}
          </li>
          <li>
            {t(
              'settings.system.extensionBridge.installStep2',
              'Open the extension icon and wait until the status shows Connected.',
            )}
          </li>
          <li>
            {t(
              'settings.system.extensionBridge.installStep3',
              'Leave the extension on. You do not need to open this page every time you restart LibrAgent.',
            )}
          </li>
        </ol>
      ) : null}

      <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
        <CollapsibleTrigger asChild>
          <Button type="button" variant="ghost" className="h-8 px-2 text-xs">
            {advancedOpen
              ? t(
                  'settings.system.extensionBridge.hideAdvanced',
                  'Hide advanced',
                )
              : t(
                  'settings.system.extensionBridge.showAdvanced',
                  'Show advanced',
                )}
          </Button>
        </CollapsibleTrigger>
        <CollapsibleContent className="space-y-2 pt-2 text-xs text-muted-foreground">
          {status ? (
            <>
              <p>
                <span className="font-medium text-foreground">
                  {t('settings.system.extensionBridge.portLabel', 'Port')}:{' '}
                </span>
                {status.port}
              </p>
              <p>
                <span className="font-medium text-foreground">
                  {t('settings.system.extensionBridge.tokenLabel', 'Token')}
                  :{' '}
                </span>
                {status.tokenHint}
              </p>
              <p>
                <span className="font-medium text-foreground">
                  {t(
                    'settings.system.extensionBridge.modeLabel',
                    'Connection mode',
                  )}
                  :{' '}
                </span>
                {status.backendMode}
              </p>
            </>
          ) : null}
          <p className="leading-relaxed">
            {t(
              'settings.system.extensionBridge.advancedNote',
              'Port and token are for support or local overrides. Most people only need the Store install and a running LibrAgent app.',
            )}
          </p>
        </CollapsibleContent>
      </Collapsible>
    </div>
  );
}
