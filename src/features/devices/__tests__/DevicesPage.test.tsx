import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), dismiss: vi.fn() },
}));

vi.mock('@/lib/backend/devices', () => ({
  generatePairingTicket: vi.fn(),
  getCustomRelayUrl: vi.fn(),
  listDevices: vi.fn(),
  redeemPairingTicket: vi.fn(),
  revokeDevice: vi.fn(),
  setCustomRelayUrl: vi.fn(),
  updateDevicePermissions: vi.fn(),
}));

import {
  generatePairingTicket,
  getCustomRelayUrl,
  listDevices,
  revokeDevice,
} from '@/lib/backend/devices';
import { DevicesPage } from '../DevicesPage';

const onlineDevice = {
  nodeId: 'node-1',
  name: "Alice's PC",
  platform: 'linux',
  online: true,
  pairedAt: 1_700_000_000_000,
  lastSeenAt: 1_700_000_000_000,
  allowRemoteDelegation: true,
  maxExecutionMode: 'yolo',
  workspaceRoot: null,
};

describe('DevicesPage (#3660)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getCustomRelayUrl).mockResolvedValue(null);
  });

  it('lists paired devices with online status', async () => {
    vi.mocked(listDevices).mockResolvedValue([onlineDevice]);

    render(<DevicesPage />);

    expect(await screen.findByText('Paired devices')).toBeInTheDocument();
    expect(screen.getByText("Alice's PC")).toBeInTheDocument();
    expect(screen.getByText('linux')).toBeInTheDocument();
    expect(screen.getByTestId('device-status-node-1')).toHaveTextContent(
      'Online',
    );
    expect(screen.getByTestId('device-revoke-node-1')).toBeInTheDocument();
  });

  it('shows the empty state when no device is paired', async () => {
    vi.mocked(listDevices).mockResolvedValue([]);

    render(<DevicesPage />);

    expect(await screen.findByTestId('devices-empty')).toBeInTheDocument();
  });

  it('revokes a device and refreshes the list', async () => {
    vi.mocked(listDevices).mockResolvedValue([onlineDevice]);
    vi.mocked(revokeDevice).mockResolvedValue(undefined);

    render(<DevicesPage />);
    await screen.findByTestId('device-revoke-node-1');

    fireEvent.click(screen.getByTestId('device-revoke-node-1'));

    await waitFor(() =>
      expect(revokeDevice).toHaveBeenCalledWith('node-1'),
    );
    await waitFor(() => expect(toast.success).toHaveBeenCalled());
    // The list is refreshed after revoking.
    await waitFor(() => expect(listDevices).toHaveBeenCalledTimes(2));
  });

  it('generates a pairing ticket and shows it', async () => {
    vi.mocked(listDevices).mockResolvedValue([]);
    vi.mocked(generatePairingTicket).mockResolvedValue({
      ticket: 'TK-123',
      expiresAt: Date.now() + 60_000,
    });

    render(<DevicesPage />);
    await screen.findByTestId('devices-empty');

    fireEvent.click(screen.getByTestId('generate-ticket-button'));

    const display = await screen.findByTestId('ticket-display');
    expect(display).toBeInTheDocument();
    const textarea = display.querySelector('textarea');
    expect(textarea).toHaveValue('TK-123');
  });
});