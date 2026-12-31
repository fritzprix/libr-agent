import { beforeEach, describe, expect, it, vi } from 'vitest';

const mockSafeInvoke = vi.hoisted(() => vi.fn());

vi.mock('./core', () => ({
  safeInvoke: (...args: unknown[]) => mockSafeInvoke(...args),
}));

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
} from './devices';

describe('devices backend bridge (#3660)', () => {
  beforeEach(() => {
    mockSafeInvoke.mockReset();
  });

  it('generatePairingTicket invokes generate_pairing_ticket', async () => {
    mockSafeInvoke.mockResolvedValue({ ticket: 'TK-1', expiresAt: 42 });

    await expect(generatePairingTicket()).resolves.toEqual({
      ticket: 'TK-1',
      expiresAt: 42,
    });
    expect(mockSafeInvoke).toHaveBeenCalledWith('generate_pairing_ticket');
  });

  it('redeemPairingTicket passes the ticket through', async () => {
    mockSafeInvoke.mockResolvedValue({ nodeId: 'node-1' });

    await redeemPairingTicket('TK-1');

    expect(mockSafeInvoke).toHaveBeenCalledWith('redeem_pairing_ticket', {
      ticket: 'TK-1',
    });
  });

  it('listDevices invokes list_devices', async () => {
    // #3871: the command answers with a structured list, not a bare array.
    mockSafeInvoke.mockResolvedValue({
      devices: [{ nodeId: 'node-1' }],
      p2pRunning: true,
    });

    await expect(listDevices()).resolves.toEqual({
      devices: [{ nodeId: 'node-1' }],
      p2pRunning: true,
    });
    expect(mockSafeInvoke).toHaveBeenCalledWith('list_devices');
  });

  it('updateDevicePermissions sends camelCase args with a nullable workspace root', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await updateDevicePermissions('node-1', true, 'yolo');

    expect(mockSafeInvoke).toHaveBeenCalledWith('update_device_permissions', {
      nodeId: 'node-1',
      allowRemoteDelegation: true,
      maxExecutionMode: 'yolo',
      workspaceRoot: null,
    });
  });

  it('updateDevicePermissions keeps an explicit workspace root', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await updateDevicePermissions('node-1', false, 'normal', '/work');

    expect(mockSafeInvoke).toHaveBeenCalledWith('update_device_permissions', {
      nodeId: 'node-1',
      allowRemoteDelegation: false,
      maxExecutionMode: 'normal',
      workspaceRoot: '/work',
    });
  });

  it('revokeDevice invokes revoke_device with the node id', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await revokeDevice('node-1');

    expect(mockSafeInvoke).toHaveBeenCalledWith('revoke_device', {
      nodeId: 'node-1',
    });
  });

  it('getCustomRelayUrl invokes get_custom_relay_url', async () => {
    mockSafeInvoke.mockResolvedValue('https://relay.example:443');

    await expect(getCustomRelayUrl()).resolves.toBe('https://relay.example:443');
    expect(mockSafeInvoke).toHaveBeenCalledWith('get_custom_relay_url');
  });

  it('setCustomRelayUrl passes null through to clear the relay', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await setCustomRelayUrl(null);

    expect(mockSafeInvoke).toHaveBeenCalledWith('set_custom_relay_url', {
      url: null,
    });
  });

  it('getLanOnly invokes get_lan_only', async () => {
    mockSafeInvoke.mockResolvedValue(true);

    await expect(getLanOnly()).resolves.toBe(true);
    expect(mockSafeInvoke).toHaveBeenCalledWith('get_lan_only');
  });

  it('setLanOnly invokes set_lan_only with the boolean', async () => {
    mockSafeInvoke.mockResolvedValue(undefined);

    await setLanOnly(true);

    expect(mockSafeInvoke).toHaveBeenCalledWith('set_lan_only', {
      lanOnly: true,
    });
  });
});