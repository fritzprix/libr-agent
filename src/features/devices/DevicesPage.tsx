import { useCallback, useEffect, useState } from 'react';
import { useTranslation } from 'react-i18next';
import { toast } from 'sonner';
import { AlertTriangle, Loader2 } from 'lucide-react';
import { Badge } from '@/components/ui/badge';
import { Button } from '@/components/ui/button';
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from '@/components/ui/card';
import { Input } from '@/components/ui/input';
import { Label } from '@/components/ui/label';
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from '@/components/ui/select';
import { Switch } from '@/components/ui/switch';
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog';
import {
  generatePairingTicket,
  getCustomRelayUrl,
  getLanOnly,
  listDevices,
  redeemPairingTicket,
  revokeDevice,
  setCustomRelayUrl,
  setLanOnly,
  updateDevicePermissions,
  type DeviceInfo,
} from '@/lib/backend/devices';
import { formatRelativeTime } from '@/lib/date-utils';
import { ModelSettingsImportDialog } from './ModelSettingsImportDialog';

/** The execution mode ceilings a peer may be limited to (#3659). */
const EXECUTION_MODES = ['normal', 'yolo', 'unsafe'] as const;

function errorMessage(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/** The Devices tab (#3660): pairing, relay URL, and per-device management. */
export function DevicesPage() {
  const { t } = useTranslation();
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [loading, setLoading] = useState(true);
  // The local P2P service state (#3871): false when the service failed to
  // start, which makes every `online` flag meaningless. Defaults to true so
  // the banner never flashes before the first listDevices() settles.
  const [p2pRunning, setP2pRunning] = useState(true);
  const [ticket, setTicket] = useState<string | null>(null);
  const [ticketExpiresAt, setTicketExpiresAt] = useState<number | null>(null);
  const [generating, setGenerating] = useState(false);
  const [redeemInput, setRedeemInput] = useState('');
  const [redeeming, setRedeeming] = useState(false);
  const [relayUrl, setRelayUrl] = useState('');
  const [relaySaving, setRelaySaving] = useState(false);
  // LAN-only opt-out (#3873): disables the built-in public relays. Applies
  // on the next app restart, like the custom relay URL.
  const [lanOnly, setLanOnlyState] = useState(false);
  const [lanOnlySaving, setLanOnlySaving] = useState(false);
  // Bumped when a workspace-root save fails so the uncontrolled input
  // remounts back to the stored value (#3660 review S1.2).
  const [workspaceSync, setWorkspaceSync] = useState(0);
  // Per-device pending states (#3869): `listDevices` probes every peer with
  // a live dial (up to DIAL_TIMEOUT each), so edits must not await a list
  // refresh. While a device saves or revokes, its controls are disabled and
  // a spinner shows instead.
  const [savingPermissions, setSavingPermissions] = useState<
    Record<string, boolean>
  >({});
  const [revoking, setRevoking] = useState<Record<string, boolean>>({});
  // The #3662 import flow: the peer to ask about, and the peer whose import
  // dialog is open. The dialog mounts only while open, so every open starts
  // from the default state.
  const [importPrompt, setImportPrompt] = useState<{
    nodeId: string;
    name: string;
  } | null>(null);
  const [importTarget, setImportTarget] = useState<{
    nodeId: string;
    name: string;
  } | null>(null);

  const refresh = useCallback(async () => {
    try {
      const list = await listDevices();
      setDevices(list.devices);
      setP2pRunning(list.p2pRunning);
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    getCustomRelayUrl()
      .then((url) => setRelayUrl(url ?? ''))
      .catch(() => {
        // The relay field stays empty; saving still works.
      });
    getLanOnly()
      .then((value) => setLanOnlyState(value))
      .catch(() => {
        // The switch stays off; toggling still works.
      });
  }, [refresh]);

  // The issuer side gets no event when a ticket is redeemed (#3662): poll
  // the device list while a ticket is active and offer the import as soon as
  // the new peer shows up. The loop is sequential (#3870): each poll starts
  // 3 s after the previous listDevices() settles, so a slow probe sweep (up
  // to DIAL_TIMEOUT per offline peer) can never pile up the overlapping
  // requests a fixed setInterval produced.
  useEffect(() => {
    if (!ticket) {
      return;
    }
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const known = new Set(devices.map((device) => device.nodeId));
    const poll = async () => {
      try {
        const list = await listDevices();
        if (cancelled) return;
        const fresh = list.devices.find((device) => !known.has(device.nodeId));
        if (fresh) {
          setTicket(null);
          setTicketExpiresAt(null);
          setDevices(list.devices);
          setP2pRunning(list.p2pRunning);
          setImportPrompt({ nodeId: fresh.nodeId, name: fresh.name });
          return;
        }
      } catch {
        // Keep polling; the next cycle retries.
      }
      if (!cancelled) {
        timer = setTimeout(() => void poll(), 3000);
      }
    };
    timer = setTimeout(() => void poll(), 3000);
    return () => {
      cancelled = true;
      if (timer !== undefined) clearTimeout(timer);
    };
  }, [ticket, devices]);

  const handleGenerate = async () => {
    setGenerating(true);
    try {
      const info = await generatePairingTicket();
      setTicket(info.ticket);
      setTicketExpiresAt(info.expiresAt);
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setGenerating(false);
    }
  };

  const handleCopy = async () => {
    if (!ticket) return;
    try {
      await navigator.clipboard.writeText(ticket);
      toast.success(t('devices.pair.copied'));
    } catch {
      toast.error(t('devices.pair.copyFailed'));
    }
  };

  const handleRedeem = async () => {
    const text = redeemInput.trim();
    if (!text) return;
    setRedeeming(true);
    try {
      const device = await redeemPairingTicket(text);
      toast.success(t('devices.pair.paired', { name: device.name }));
      setRedeemInput('');
      // Upsert the returned peer directly (#3870): redeem_pairing_ticket
      // already answers with the stored DeviceDto (online: true,
      // device_commands.rs), so the probe-stalling list refresh would only
      // delay the import prompt by up to DIAL_TIMEOUT per offline peer.
      setDevices((list) => [
        ...list.filter((d) => d.nodeId !== device.nodeId),
        device,
      ]);
      // Ask right away whether to import the new peer's model settings
      // (#3662); declining changes nothing.
      setImportPrompt({ nodeId: device.nodeId, name: device.name });
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setRedeeming(false);
    }
  };

  const handleRelaySave = async () => {
    const value = relayUrl.trim();
    setRelaySaving(true);
    try {
      await setCustomRelayUrl(value === '' ? null : value);
      toast.success(
        value === '' ? t('devices.relay.cleared') : t('devices.relay.saved'),
      );
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setRelaySaving(false);
    }
  };

  // LAN-only toggle (#3873): saves immediately; the running connection keeps
  // its relay mode until the app restarts (same caveat as the relay URL).
  const handleLanOnlyToggle = async (checked: boolean) => {
    setLanOnlySaving(true);
    try {
      await setLanOnly(checked);
      setLanOnlyState(checked);
      toast.success(t('devices.relay.lanOnly.saved'));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setLanOnlySaving(false);
    }
  };

  const handlePermissions = async (
    device: DeviceInfo,
    patch: {
      allowRemoteDelegation?: boolean;
      maxExecutionMode?: string;
      workspaceRoot?: string | null;
    },
  ) => {
    // One save per device at a time (#3869): the controls are disabled
    // while saving, and this guard backstops a concurrent second edit.
    if (savingPermissions[device.nodeId]) return;
    // Canonicalize like the backend (`device_commands.rs` trims and maps
    // empty to null) so the optimistic value equals the stored one.
    const nextDelegation =
      patch.allowRemoteDelegation ?? device.allowRemoteDelegation;
    const nextMode = patch.maxExecutionMode ?? device.maxExecutionMode;
    const nextWorkspace =
      (patch.workspaceRoot ?? device.workspaceRoot ?? '').trim() || null;
    // Optimistic update (#3869): the list refresh probes every peer (up to
    // DIAL_TIMEOUT each), so the edit must not wait for it.
    setDevices((list) =>
      list.map((d) =>
        d.nodeId === device.nodeId
          ? {
              ...d,
              allowRemoteDelegation: nextDelegation,
              maxExecutionMode: nextMode,
              workspaceRoot: nextWorkspace,
            }
          : d,
      ),
    );
    setSavingPermissions((map) => ({ ...map, [device.nodeId]: true }));
    try {
      await updateDevicePermissions(
        device.nodeId,
        nextDelegation,
        nextMode,
        nextWorkspace,
      );
      toast.success(t('devices.device.permissionsSaved'));
    } catch (err) {
      toast.error(errorMessage(err));
      // Roll back only the three permission fields so a concurrent probe
      // refresh of `online`/`lastSeenAt` is not clobbered (#3869).
      setDevices((list) =>
        list.map((d) =>
          d.nodeId === device.nodeId
            ? {
                ...d,
                allowRemoteDelegation: device.allowRemoteDelegation,
                maxExecutionMode: device.maxExecutionMode,
                workspaceRoot: device.workspaceRoot ?? null,
              }
            : d,
        ),
      );
      if (patch.workspaceRoot !== undefined) {
        // The stored value did not change; remount the input so its text
        // snaps back to what is actually saved (#3660 review S1.2).
        setWorkspaceSync((n) => n + 1);
      }
    } finally {
      setSavingPermissions((map) => {
        const next = { ...map };
        delete next[device.nodeId];
        return next;
      });
    }
  };

  const handleRevoke = async (device: DeviceInfo) => {
    if (revoking[device.nodeId]) return;
    setRevoking((map) => ({ ...map, [device.nodeId]: true }));
    try {
      await revokeDevice(device.nodeId);
      toast.success(t('devices.device.revoked', { name: device.name }));
      // Optimistic removal (#3869): no list refresh — the probe sweep would
      // stall the UI for up to DIAL_TIMEOUT per offline peer.
      setDevices((list) => list.filter((d) => d.nodeId !== device.nodeId));
    } catch (err) {
      toast.error(errorMessage(err));
    } finally {
      setRevoking((map) => {
        const next = { ...map };
        delete next[device.nodeId];
        return next;
      });
    }
  };

  return (
    <div
      className="container mx-auto max-w-3xl space-y-6 p-6"
      data-testid="devices-page"
    >
      <div>
        <h1 className="text-2xl font-semibold">{t('devices.title')}</h1>
        <p className="text-muted-foreground text-sm">
          {t('devices.description')}
        </p>
      </div>

      <Card>
        <CardHeader>
          <CardTitle>{t('devices.pair.title')}</CardTitle>
          <CardDescription>{t('devices.pair.description')}</CardDescription>
        </CardHeader>
        <CardContent className="space-y-4">
          <div className="flex items-center gap-2">
            <Button
              onClick={() => void handleGenerate()}
              disabled={generating}
              data-testid="generate-ticket-button"
            >
              {t('devices.pair.generate')}
            </Button>
            {ticket && (
              <Button
                variant="outline"
                onClick={() => void handleCopy()}
                data-testid="copy-ticket-button"
              >
                {t('devices.pair.copy')}
              </Button>
            )}
          </div>
          {ticket && (
            <div className="space-y-1" data-testid="ticket-display">
              <textarea
                readOnly
                value={ticket}
                rows={3}
                className="border-input bg-background w-full rounded-md border p-2 font-mono text-xs"
                aria-label={t('devices.pair.title')}
              />
              <p className="text-muted-foreground text-xs">
                {t('devices.pair.expires', {
                  time: new Date(ticketExpiresAt ?? 0).toLocaleTimeString(),
                })}
              </p>
            </div>
          )}
          <div className="space-y-2">
            <Label htmlFor="redeem-ticket-input">
              {t('devices.pair.redeemLabel')}
            </Label>
            <div className="flex gap-2">
              <Input
                id="redeem-ticket-input"
                value={redeemInput}
                onChange={(event) => setRedeemInput(event.target.value)}
                placeholder={t('devices.pair.redeemPlaceholder')}
                data-testid="redeem-input"
              />
              <Button
                onClick={() => void handleRedeem()}
                disabled={redeeming || redeemInput.trim() === ''}
                data-testid="redeem-button"
              >
                {t('devices.pair.redeem')}
              </Button>
            </div>
          </div>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>{t('devices.relay.title')}</CardTitle>
          <CardDescription>{t('devices.relay.description')}</CardDescription>
        </CardHeader>
        <CardContent className="space-y-2">
          <div className="flex gap-2">
            <Input
              value={relayUrl}
              onChange={(event) => setRelayUrl(event.target.value)}
              placeholder={t('devices.relay.placeholder')}
              data-testid="relay-input"
            />
            <Button
              onClick={() => void handleRelaySave()}
              disabled={relaySaving}
              data-testid="relay-save-button"
            >
              {t('devices.relay.save')}
            </Button>
          </div>
          <div className="flex items-start justify-between gap-4 rounded-md border p-3">
            <div className="space-y-1">
              <Label htmlFor="lan-only-switch">
                {t('devices.relay.lanOnly.label')}
              </Label>
              <p className="text-muted-foreground text-xs">
                {t('devices.relay.lanOnly.description')}
              </p>
            </div>
            <Switch
              id="lan-only-switch"
              data-testid="lan-only-switch"
              checked={lanOnly}
              disabled={lanOnlySaving}
              onCheckedChange={(checked) => void handleLanOnlyToggle(checked)}
            />
          </div>
          <p className="text-muted-foreground text-xs">
            {t('devices.relay.restartHint')}
          </p>
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>{t('devices.list.title')}</CardTitle>
        </CardHeader>
        <CardContent className="space-y-3">
          {!loading && !p2pRunning && (
            /* #3871: the local P2P service failed to start, so every peer
             * would misleadingly show "Offline". Say so instead. */
            <div
              className="rounded-xl border border-warning/20 bg-warning/5 p-4 flex gap-3 items-start"
              role="alert"
              data-testid="devices-p2p-unavailable"
            >
              <AlertTriangle
                className="h-5 w-5 shrink-0 text-warning mt-0.5"
                aria-hidden="true"
              />
              <p className="text-xs text-muted-foreground leading-relaxed">
                {t('devices.p2pUnavailable')}
              </p>
            </div>
          )}
          {loading && (
            <p
              className="text-muted-foreground text-sm"
              data-testid="devices-loading"
            >
              {t('devices.list.loading')}
            </p>
          )}
          {!loading && devices.length === 0 && (
            <p
              className="text-muted-foreground text-sm"
              data-testid="devices-empty"
            >
              {t('devices.list.empty')}
            </p>
          )}
          {devices.map((device) => {
            const saving = Boolean(savingPermissions[device.nodeId]);
            // Relative "last seen" (#3869): `lastSeenAt` always arrives from
            // the backend (set at pairing, refreshed on every hello).
            const lastSeen =
              formatRelativeTime(new Date(device.lastSeenAt), new Date()) ?? '';
            return (
              <div
                key={device.nodeId}
                className="space-y-3 rounded-lg border p-4"
                data-testid={`device-row-${device.nodeId}`}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="min-w-0">
                    <span className="truncate font-medium">{device.name}</span>
                    <span className="text-muted-foreground ml-2 text-xs">
                      {device.platform}
                    </span>
                    <p
                      className="text-muted-foreground text-xs"
                      data-testid={`device-last-seen-${device.nodeId}`}
                    >
                      {t('devices.device.lastSeen', { time: lastSeen })}
                    </p>
                  </div>
                  <div className="flex items-center gap-2">
                    {saving && (
                      /* The testid sits on a static wrapper, not the
                       * rotating svg: a CSS rotation changes the element's
                       * own bounding box every frame, so the CI settle check
                       * (ci-ui-snapshot.mjs settleOnScreen) can never
                       * stabilize on macOS. Transforms on children do not
                       * affect the wrapper's border box (#3869, #3825
                       * convention). */
                      <span
                        className="text-muted-foreground inline-flex"
                        aria-label={t('devices.device.saving')}
                        data-testid={`device-saving-${device.nodeId}`}
                      >
                        <Loader2
                          className="h-3.5 w-3.5 animate-spin"
                          aria-hidden="true"
                        />
                      </span>
                    )}
                    <Badge
                      variant={device.online ? 'default' : 'secondary'}
                      data-testid={`device-status-${device.nodeId}`}
                    >
                      {device.online
                        ? t('devices.list.online')
                        : t('devices.list.offline')}
                    </Badge>
                  </div>
                </div>
                <div className="flex items-center gap-2">
                  <Switch
                    id={`delegation-${device.nodeId}`}
                    checked={device.allowRemoteDelegation}
                    disabled={saving}
                    onCheckedChange={(checked) =>
                      void handlePermissions(device, {
                        allowRemoteDelegation: checked,
                      })
                    }
                    data-testid={`device-delegation-${device.nodeId}`}
                  />
                  <Label htmlFor={`delegation-${device.nodeId}`}>
                    {t('devices.device.delegation')}
                  </Label>
                </div>
                <div className="grid gap-3 sm:grid-cols-2">
                  <div className="space-y-1">
                    <Label htmlFor={`mode-${device.nodeId}`}>
                      {t('devices.device.maxMode')}
                    </Label>
                    <Select
                      value={device.maxExecutionMode}
                      disabled={saving}
                      onValueChange={(mode) =>
                        void handlePermissions(device, {
                          maxExecutionMode: mode,
                        })
                      }
                    >
                      <SelectTrigger
                        id={`mode-${device.nodeId}`}
                        data-testid={`device-mode-${device.nodeId}`}
                      >
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        {EXECUTION_MODES.map((mode) => (
                          <SelectItem key={mode} value={mode}>
                            {t(`devices.mode.${mode}`)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <div className="space-y-1">
                    <Label htmlFor={`workspace-${device.nodeId}`}>
                      {t('devices.device.workspaceRoot')}
                    </Label>
                    <Input
                      key={`${device.nodeId}:${device.workspaceRoot ?? ''}:${workspaceSync}`}
                      id={`workspace-${device.nodeId}`}
                      defaultValue={device.workspaceRoot ?? ''}
                      disabled={saving}
                      placeholder={t('devices.device.workspaceRootPlaceholder')}
                      onBlur={(event) => {
                        const next = event.target.value;
                        if (next !== (device.workspaceRoot ?? '')) {
                          void handlePermissions(device, {
                            workspaceRoot: next,
                          });
                        }
                      }}
                      data-testid={`device-workspace-${device.nodeId}`}
                    />
                  </div>
                </div>
                <Button
                  variant="destructive"
                  size="sm"
                  onClick={() => void handleRevoke(device)}
                  disabled={Boolean(revoking[device.nodeId])}
                  data-testid={`device-revoke-${device.nodeId}`}
                >
                  {t('devices.device.revoke')}
                </Button>
              </div>
            );
          })}
        </CardContent>
      </Card>

      {importPrompt && (
        <Dialog
          open
          onOpenChange={(open) => {
            if (!open) {
              setImportPrompt(null);
            }
          }}
        >
          <DialogContent data-testid="import-prompt-dialog">
            <DialogHeader>
              <DialogTitle>
                {t('devices.import.promptTitle', { name: importPrompt.name })}
              </DialogTitle>
              <DialogDescription>
                {t('devices.import.promptDescription')}
              </DialogDescription>
            </DialogHeader>
            <DialogFooter>
              <Button
                variant="outline"
                onClick={() => setImportPrompt(null)}
                data-testid="import-prompt-dismiss"
              >
                {t('devices.import.promptDismiss')}
              </Button>
              <Button
                onClick={() => {
                  setImportTarget(importPrompt);
                  setImportPrompt(null);
                }}
                data-testid="import-prompt-import"
              >
                {t('devices.import.promptImport')}
              </Button>
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )}

      {importTarget && (
        <ModelSettingsImportDialog
          nodeId={importTarget.nodeId}
          deviceName={importTarget.name}
          open
          onOpenChange={(open) => {
            if (!open) {
              setImportTarget(null);
            }
          }}
        />
      )}
    </div>
  );
}

export default DevicesPage;
