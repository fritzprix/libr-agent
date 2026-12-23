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
  /** Live reachability probe; false when the P2P service is not running. */
  online: boolean;
  pairedAt: number;
  lastSeenAt: number;
  allowRemoteDelegation: boolean;
  maxExecutionMode: string;
  workspaceRoot?: string | null;
}

/** Generates a one-time pairing ticket for another device to redeem. */
export async function generatePairingTicket(): Promise<PairingTicketInfo> {
  return safeInvoke<PairingTicketInfo>('generate_pairing_ticket');
}

/** Redeems a pairing ticket from another device and pairs with it. */
export async function redeemPairingTicket(ticket: string): Promise<DeviceInfo> {
  return safeInvoke<DeviceInfo>('redeem_pairing_ticket', { ticket });
}

/** Lists paired devices with a live online/offline status for each. */
export async function listDevices(): Promise<DeviceInfo[]> {
  return safeInvoke<DeviceInfo[]>('list_devices');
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
