import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';

vi.mock('sonner', () => ({
  toast: { success: vi.fn(), error: vi.fn(), info: vi.fn(), dismiss: vi.fn() },
}));

vi.mock('@/lib/backend/devices', () => ({
  generatePairingTicket: vi.fn(),
  getCustomRelayUrl: vi.fn(),
  getLanOnly: vi.fn(),
  listDevices: vi.fn(),
  redeemPairingTicket: vi.fn(),
  revokeDevice: vi.fn(),
  setCustomRelayUrl: vi.fn(),
  setLanOnly: vi.fn(),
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
  getLanOnly,
  listDevices,
  previewPeerModelSettings,
  redeemPairingTicket,
  revokeDevice,
  setLanOnly,
  updateDevicePermissions,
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
    vi.mocked(getLanOnly).mockResolvedValue(false);
  });

  it('lists paired devices with online status', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });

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
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });

    render(<DevicesPage />);

    expect(await screen.findByTestId('devices-empty')).toBeInTheDocument();
  });

  it('saves the LAN-only setting when the relay switch is toggled (#3873)', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });

    render(<DevicesPage />);
    const toggle = await screen.findByTestId('lan-only-switch');
    expect(toggle).toHaveAttribute('aria-checked', 'false');

    fireEvent.click(toggle);

    await waitFor(() => expect(setLanOnly).toHaveBeenCalledWith(true));
    await waitFor(() =>
      expect(screen.getByTestId('lan-only-switch')).toHaveAttribute(
        'aria-checked',
        'true',
      ),
    );
  });

  it('revokes a device and removes it locally without a list refresh', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
    vi.mocked(revokeDevice).mockResolvedValue(undefined);

    render(<DevicesPage />);
    await screen.findByTestId('device-revoke-node-1');

    fireEvent.click(screen.getByTestId('device-revoke-node-1'));

    await waitFor(() =>
      expect(revokeDevice).toHaveBeenCalledWith('node-1'),
    );
    await waitFor(() => expect(toast.success).toHaveBeenCalled());
    // The revoked device leaves the local list immediately; the probe-stalling
    // list refresh is gone (#3869).
    await waitFor(() =>
      expect(
        screen.queryByTestId('device-row-node-1'),
      ).not.toBeInTheDocument(),
    );
    expect(listDevices).toHaveBeenCalledTimes(1);
  });

  it('generates a pairing ticket and shows it', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });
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
    vi.mocked(getLanOnly).mockResolvedValue(false);
    vi.mocked(previewPeerModelSettings).mockResolvedValue(emptyPreview);
    vi.mocked(applyPeerModelSettings).mockResolvedValue({
      added: 0,
      overwritten: 0,
      kept: 0,
    });
  });

  it('asks to import after redeeming a ticket and Cancel writes nothing', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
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
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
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
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });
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
      vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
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

describe('DevicesPage polling and redeem (#3870)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getCustomRelayUrl).mockResolvedValue(null);
  });

  it('does not start a second listDevices() while the first poll is pending', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });
    vi.mocked(generatePairingTicket).mockResolvedValue({
      ticket: 'TK-1',
      expiresAt: Date.now() + 60_000,
    });

    vi.useFakeTimers();
    try {
      render(<DevicesPage />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      // The mount refresh consumed the first listDevices() call.
      expect(listDevices).toHaveBeenCalledTimes(1);

      fireEvent.click(screen.getByTestId('generate-ticket-button'));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByTestId('ticket-display')).toBeInTheDocument();

      // The first poll fires and stays pending: hold its promise open.
      type ListResult = Awaited<ReturnType<typeof listDevices>>;
      let resolvePoll!: (value: ListResult) => void;
      const pending = new Promise<ListResult>((resolve) => {
        resolvePoll = resolve;
      });
      vi.mocked(listDevices).mockReturnValueOnce(pending);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(3000);
      });
      expect(listDevices).toHaveBeenCalledTimes(2);

      // While the first poll is pending, more clock must not start another.
      await act(async () => {
        await vi.advanceTimersByTimeAsync(9000);
      });
      expect(listDevices).toHaveBeenCalledTimes(2);

      // Once it settles, the next poll starts 3 s later (sequential loop).
      await act(async () => {
        resolvePoll({ devices: [], p2pRunning: true });
        await vi.advanceTimersByTimeAsync(3000);
      });
      expect(listDevices).toHaveBeenCalledTimes(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it('redeems a ticket and upserts the peer without a list refresh', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [],
      p2pRunning: true,
    });
    vi.mocked(redeemPairingTicket).mockResolvedValue(onlineDevice);

    render(<DevicesPage />);
    await screen.findByTestId('devices-empty');
    expect(listDevices).toHaveBeenCalledTimes(1);

    fireEvent.change(screen.getByTestId('redeem-input'), {
      target: { value: 'TK-1' },
    });
    fireEvent.click(screen.getByTestId('redeem-button'));

    // The import prompt opens immediately and the returned DeviceInfo is
    // upserted into local state — no further listDevices() probe sweep.
    expect(
      await screen.findByTestId('import-prompt-dialog'),
    ).toBeInTheDocument();
    expect(listDevices).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId('device-row-node-1')).toBeInTheDocument();
  });
});

describe('DevicesPage permission saves (#3869)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getCustomRelayUrl).mockResolvedValue(null);
    vi.mocked(getLanOnly).mockResolvedValue(false);
  });

  it('saves optimistically: flips the control, disables the device controls, shows a spinner, and never re-probes the list', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
    let settleSave!: () => void;
    vi.mocked(updateDevicePermissions).mockReturnValue(
      new Promise<void>((resolve) => {
        settleSave = resolve;
      }),
    );

    render(<DevicesPage />);
    const toggle = await screen.findByTestId('device-delegation-node-1');
    expect(toggle).toHaveAttribute('data-state', 'checked');

    fireEvent.click(toggle);

    // The optimistic flip is visible before the IPC settles ...
    await waitFor(() =>
      expect(screen.getByTestId('device-delegation-node-1')).toHaveAttribute(
        'data-state',
        'unchecked',
      ),
    );
    // ... all three permission controls are disabled ...
    expect(screen.getByTestId('device-delegation-node-1')).toBeDisabled();
    expect(screen.getByTestId('device-mode-node-1')).toBeDisabled();
    expect(screen.getByTestId('device-workspace-node-1')).toBeDisabled();
    // ... and a compact spinner shows.
    expect(screen.getByTestId('device-saving-node-1')).toBeInTheDocument();

    // A second toggle while the save is pending must not start another one.
    fireEvent.click(screen.getByTestId('device-delegation-node-1'));

    settleSave();
    await waitFor(() =>
      expect(
        screen.queryByTestId('device-saving-node-1'),
      ).not.toBeInTheDocument(),
    );
    expect(updateDevicePermissions).toHaveBeenCalledTimes(1);
    expect(updateDevicePermissions).toHaveBeenCalledWith(
      'node-1',
      false,
      'yolo',
      null,
    );
    expect(toast.success).toHaveBeenCalled();
    // No probe-stalling list refresh after the save (#3869).
    expect(listDevices).toHaveBeenCalledTimes(1);
  });

  it('rolls the three permission fields back when the save fails', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
    vi.mocked(updateDevicePermissions).mockRejectedValue(
      new Error('db down'),
    );

    render(<DevicesPage />);
    const toggle = await screen.findByTestId('device-delegation-node-1');
    expect(toggle).toHaveAttribute('data-state', 'checked');

    fireEvent.click(toggle);

    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('db down'));
    // The optimistic flip is rolled back and the spinner clears.
    await waitFor(() =>
      expect(screen.getByTestId('device-delegation-node-1')).toHaveAttribute(
        'data-state',
        'checked',
      ),
    );
    expect(
      screen.queryByTestId('device-saving-node-1'),
    ).not.toBeInTheDocument();
    // Unrelated probe fields survive the rollback, and the list is not
    // re-probed (#3869).
    expect(screen.getByTestId('device-status-node-1')).toHaveTextContent(
      'Online',
    );
    expect(listDevices).toHaveBeenCalledTimes(1);
  });

  it('trims the workspace root before IPC and resets the input when the save fails', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });
    vi.mocked(updateDevicePermissions).mockRejectedValue(
      new Error('db down'),
    );

    render(<DevicesPage />);
    const input = await screen.findByTestId('device-workspace-node-1');
    expect(input).toHaveValue('');

    fireEvent.change(input, { target: { value: '  /work/spaced  ' } });
    fireEvent.blur(input);

    // The padded value is trimmed to match the backend canonicalization.
    await waitFor(() =>
      expect(updateDevicePermissions).toHaveBeenCalledWith(
        'node-1',
        true,
        'yolo',
        '/work/spaced',
      ),
    );
    await waitFor(() => expect(toast.error).toHaveBeenCalledWith('db down'));
    // The uncontrolled input snaps back to the stored value via the
    // workspaceSync remount (#3660 review S1.2 pattern, kept by #3869).
    await waitFor(() =>
      expect(screen.getByTestId('device-workspace-node-1')).toHaveValue(''),
    );
    expect(listDevices).toHaveBeenCalledTimes(1);
  });

  it('renders the last-seen timestamp on each device card', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [{ ...onlineDevice, lastSeenAt: Date.now() - 5 * 60 * 1000 }],
      p2pRunning: true,
    });

    render(<DevicesPage />);
    const lastSeen = await screen.findByTestId('device-last-seen-node-1');
    // The localized label plus a rendered relative time (never the raw epoch).
    expect(lastSeen).toHaveTextContent('Last seen');
    expect(lastSeen.textContent).toMatch(/Last seen\s+\S/);
  });
});

describe('DevicesPage P2P unavailable banner (#3871)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(getCustomRelayUrl).mockResolvedValue(null);
  });

  it('shows the banner when the local P2P service is not running', async () => {
    // Without the service the backend reports every peer offline (#3871).
    vi.mocked(listDevices).mockResolvedValue({
      devices: [{ ...onlineDevice, online: false }],
      p2pRunning: false,
    });

    render(<DevicesPage />);

    const banner = await screen.findByTestId('devices-p2p-unavailable');
    expect(banner).toBeInTheDocument();
    expect(banner).toHaveAttribute('role', 'alert');
    // The localized copy explains the outage and the recovery step.
    expect(banner).toHaveTextContent(/device connection service/i);
    // The misleading per-peer status still renders next to the banner.
    expect(screen.getByTestId('device-status-node-1')).toHaveTextContent(
      'Offline',
    );
  });

  it('shows no banner while the local P2P service is running', async () => {
    vi.mocked(listDevices).mockResolvedValue({
      devices: [onlineDevice],
      p2pRunning: true,
    });

    render(<DevicesPage />);
    await screen.findByTestId('device-status-node-1');
    expect(
      screen.queryByTestId('devices-p2p-unavailable'),
    ).not.toBeInTheDocument();
  });
});