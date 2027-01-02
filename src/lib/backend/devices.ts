import { safeInvoke } from './core';

/** A generated pairing ticket: the encoded string plus its expiry (Unix ms). */
export interface PairingTicketInfo {
  ticket: string;
  expiresAt: number;
}

/** One paired P2P device (#3660). */
export interface DeviceInfo {
  nodeId: string;
  name: string;
  platform: string;
  /** Live reachability probe; false when the P2P service is not running
   *  (check `DeviceListInfo.p2pRunning` to tell that case apart). */
  online: boolean;
  pairedAt: number;
  lastSeenAt: number;
  allowRemoteDelegation: boolean;
  maxExecutionMode: string;
  workspaceRoot?: string | null;
}

/** The device list plus the local P2P service state (#3871). */
export interface DeviceListInfo {
  devices: DeviceInfo[];
  /** False when the local P2P service did not start: every `online` flag
   *  then reports "offline" regardless of the real peer state. */
  p2pRunning: boolean;
}

/** Generates a one-time pairing ticket for another device to redeem. */
export async function generatePairingTicket(): Promise<PairingTicketInfo> {
  return safeInvoke<PairingTicketInfo>('generate_pairing_ticket');
}

/** Redeems a pairing ticket from another device and pairs with it. */
export async function redeemPairingTicket(ticket: string): Promise<DeviceInfo> {
  return safeInvoke<DeviceInfo>('redeem_pairing_ticket', { ticket });
}

/** Lists paired devices with a live online/offline status for each, plus
 *  whether the local P2P service is running (#3871). */
export async function listDevices(): Promise<DeviceListInfo> {
  return safeInvoke<DeviceListInfo>('list_devices');
}

/** Updates one device's remote Session API permissions. */
export async function updateDevicePermissions(
  nodeId: string,
  allowRemoteDelegation: boolean,
  maxExecutionMode: string,
  workspaceRoot?: string | null,
): Promise<void> {
  return safeInvoke<void>('update_device_permissions', {
    nodeId,
    allowRemoteDelegation,
    maxExecutionMode,
    workspaceRoot: workspaceRoot ?? null,
  });
}

/** Forgets a paired device; a no-op when the node ID is not paired. */
export async function revokeDevice(nodeId: string): Promise<void> {
  return safeInvoke<void>('revoke_device', { nodeId });
}

/** The current custom relay URL, or null when unset. */
export async function getCustomRelayUrl(): Promise<string | null> {
  return safeInvoke<string | null>('get_custom_relay_url');
}

/** Sets the custom relay URL, or clears it when given null/empty. */
export async function setCustomRelayUrl(url: string | null): Promise<void> {
  return safeInvoke<void>('set_custom_relay_url', { url });
}

/** The current LAN-only setting (#3873); `false` when unset. */
export async function getLanOnly(): Promise<boolean> {
  return safeInvoke<boolean>('get_lan_only');
}

/** Sets the LAN-only setting (#3873); applies after an app restart. */
export async function setLanOnly(lanOnly: boolean): Promise<void> {
  return safeInvoke<void>('set_lan_only', { lanOnly });
}

/** One importable model/provider settings entry (#3662). */
export interface ModelSettingsImportEntry {
  /** Entry category. */
  kind: string;
  /** Provider key, custom provider id, or complexity level; empty for the plain model keys. */
  key: string;
  /** Display name; never an API key value. */
  label: string;
}

/** What an import would change (#3662). */
export interface ModelSettingsPreviewInfo {
  /** Entries the local device has no value for; imported without asking. */
  missing: ModelSettingsImportEntry[];
  /** Entries that differ from a local value; need a per-entry choice. */
  conflicts: ModelSettingsImportEntry[];
}

/** What an apply run changed (#3662). */
export interface ModelSettingsApplySummary {
  added: number;
  overwritten: number;
  kept: number;
}

/** The stable id the import dialog answers a conflict choice with (#3662). */
export function modelSettingsEntryId(entry: ModelSettingsImportEntry): string {
  return entry.key ? `${entry.kind}:${entry.key}` : entry.kind;
}

/** Previews what importing a paired device's model settings would change. */
export async function previewPeerModelSettings(
  nodeId: string,
  includeApiKeys: boolean,
): Promise<ModelSettingsPreviewInfo> {
  return safeInvoke<ModelSettingsPreviewInfo>('preview_peer_model_settings', {
    nodeId,
    includeApiKeys,
  });
}

/** Applies the model settings import with the user's per-conflict choices. */
export async function applyPeerModelSettings(
  nodeId: string,
  includeApiKeys: boolean,
  choices: Record<string, 'overwrite' | 'keep'>,
): Promise<ModelSettingsApplySummary> {
  return safeInvoke<ModelSettingsApplySummary>('apply_peer_model_settings', {
    nodeId,
    includeApiKeys,
    choices,
  });
}
