import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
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
  previewPeerModelSettings: vi.fn(),
  applyPeerModelSettings: vi.fn(),
  modelSettingsEntryId: (entry: { kind: string; key: string }) =>
    entry.key ? `${entry.kind}:${entry.key}` : entry.kind,
}));

vi.mock('@/context/SettingsContext', () => ({
  useSettings: () => ({ reload: vi.fn() }),
}));

import {
  applyPeerModelSettings,
  generatePairingTicket,
  getCustomRelayUrl,
  listDevices,
  previewPeerModelSettings,
  redeemPairingTicket,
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

const emptyPreview = { missing: [], conflicts: [] };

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

describe('DevicesPage model settings import (#3662)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getCustomRelayUrl).mockResolvedValue(null);
    vi.mocked(previewPeerModelSettings).mockResolvedValue(emptyPreview);
    vi.mocked(applyPeerModelSettings).mockResolvedValue({
      added: 0,
      overwritten: 0,
      kept: 0,
    });
  });

  it('asks to import after redeeming a ticket and Cancel writes nothing', async () => {
    vi.mocked(listDevices).mockResolvedValue([onlineDevice]);
    vi.mocked(redeemPairingTicket).mockResolvedValue(onlineDevice);

    render(<DevicesPage />);
    await screen.findByTestId('device-revoke-node-1');

    fireEvent.change(screen.getByTestId('redeem-input'), {
      target: { value: 'TK-1' },
    });
    fireEvent.click(screen.getByTestId('redeem-button'));

    const prompt = await screen.findByTestId('import-prompt-dialog');
    expect(prompt).toBeInTheDocument();

    // Dismissing the prompt previews nothing and applies nothing.
    fireEvent.click(screen.getByTestId('import-prompt-dismiss'));
    await waitFor(() =>
      expect(
        screen.queryByTestId('import-prompt-dialog'),
      ).not.toBeInTheDocument(),
    );
    expect(previewPeerModelSettings).not.toHaveBeenCalled();
    expect(applyPeerModelSettings).not.toHaveBeenCalled();
  });

  it('opens the import dialog with keys included by default; Cancel writes nothing', async () => {
    vi.mocked(listDevices).mockResolvedValue([onlineDevice]);
    vi.mocked(redeemPairingTicket).mockResolvedValue(onlineDevice);
    vi.mocked(previewPeerModelSettings).mockResolvedValue({
      missing: [
        { kind: 'serviceConfig', key: 'openai', label: 'openai' },
        {
          kind: 'complexityModelMapping',
          key: 'low',
          label: '',
        },
      ],
      conflicts: [
        { kind: 'serviceConfig', key: 'anthropic', label: 'anthropic' },
      ],
    });

    render(<DevicesPage />);
    await screen.findByTestId('device-revoke-node-1');

    fireEvent.change(screen.getByTestId('redeem-input'), {
      target: { value: 'TK-1' },
    });
    fireEvent.click(screen.getByTestId('redeem-button'));
    fireEvent.click(await screen.findByTestId('import-prompt-import'));

    // The dialog previews with keys included and lists the entries.
    await waitFor(() =>
      expect(previewPeerModelSettings).toHaveBeenCalledWith('node-1', true),
    );
    const dialog = await screen.findByTestId('import-dialog');
    expect(dialog).toBeInTheDocument();
    expect(
      screen.getByTestId('include-api-keys-checkbox'),
    ).toHaveAttribute('aria-checked', 'true');
    expect(screen.getByTestId('import-missing-list')).toHaveTextContent(
      'openai',
    );
    expect(screen.getByTestId('import-missing-list')).toHaveTextContent(
      'low',
    );
    expect(
      screen.getByTestId('conflict-choice-serviceConfig:anthropic-keep'),
    ).toBeChecked();
    expect(
      screen.getByTestId('conflict-choice-serviceConfig:anthropic-overwrite'),
    ).not.toBeChecked();

    // Cancel closes the dialog without applying anything.
    fireEvent.click(screen.getByTestId('import-cancel-button'));
    await waitFor(() =>
      expect(screen.queryByTestId('import-dialog')).not.toBeInTheDocument(),
    );
    expect(applyPeerModelSettings).not.toHaveBeenCalled();
  });

  it('offers the import on the issuer side when the ticket is redeemed', async () => {
    vi.mocked(listDevices).mockResolvedValue([]);
    vi.mocked(generatePairingTicket).mockResolvedValue({
      ticket: 'TK-1',
      expiresAt: Date.now() + 60_000,
    });

    // Fake timers from the start: the polling interval must be created
    // under them, or advancing the clock never fires it.
    vi.useFakeTimers();
    try {
      render(<DevicesPage />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByTestId('devices-empty')).toBeInTheDocument();

      fireEvent.click(screen.getByTestId('generate-ticket-button'));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByTestId('ticket-display')).toBeInTheDocument();

      // The peer shows up in the polled device list: the prompt appears and
      // the ticket display clears.
      vi.mocked(listDevices).mockResolvedValue([onlineDevice]);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(3000);
      });

      expect(screen.getByTestId('import-prompt-dialog')).toBeInTheDocument();
      expect(
        screen.queryByTestId('ticket-display'),
      ).not.toBeInTheDocument();
    } finally {
      vi.useRealTimers();
    }
  });
});