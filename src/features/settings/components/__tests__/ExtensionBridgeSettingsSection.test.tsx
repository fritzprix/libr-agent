import { act, render, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import '@testing-library/jest-dom';
import { toast } from 'sonner';
import {
  getExtensionBridgeStatus,
  type ExtensionBridgeStatus,
} from '@/lib/backend/browser';
import { ExtensionBridgeSettingsSection } from '../ExtensionBridgeSettingsSection';

vi.mock('@/lib/backend/browser', () => ({
  getExtensionBridgeStatus: vi.fn(),
}));

vi.mock('@/lib/backend/utils', () => ({
  openExternalUrl: vi.fn().mockResolvedValue(undefined),
}));

vi.mock('sonner', () => ({
  toast: {
    error: vi.fn(),
  },
}));

const disconnectedStatus: ExtensionBridgeStatus = {
  connected: false,
  port: 49200,
  tokenHint: 'abcd...1234',
  backendMode: 'local',
};

const connectedStatus: ExtensionBridgeStatus = {
  ...disconnectedStatus,
  connected: true,
};

describe('ExtensionBridgeSettingsSection (#3187)', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.clearAllMocks();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it('preserves the last known state and install controls during background polls without flickering', async () => {
    let resolveSecondPoll!: (value: ExtensionBridgeStatus) => void;
    vi.mocked(getExtensionBridgeStatus)
      .mockResolvedValueOnce(disconnectedStatus)
      .mockImplementationOnce(
        () =>
          new Promise<ExtensionBridgeStatus>((resolve) => {
            resolveSecondPoll = resolve;
          }),
      );

    render(<ExtensionBridgeSettingsSection />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(
      screen.getByText('Waiting for the Chrome extension'),
    ).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Install from Chrome Web Store' }),
    ).toBeInTheDocument();

    // Advance 5s to trigger a background poll that stays pending.
    await act(async () => {
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
    });

    expect(getExtensionBridgeStatus).toHaveBeenCalledTimes(2);
    // Must stay on the last known state instead of flickering back to "Checking…".
    expect(screen.queryByText('Checking…')).not.toBeInTheDocument();
    expect(
      screen.getByText('Waiting for the Chrome extension'),
    ).toBeInTheDocument();
    expect(
      screen.getByRole('button', { name: 'Install from Chrome Web Store' }),
    ).toBeInTheDocument();

    // Completing the poll with connected updates cleanly.
    await act(async () => {
      resolveSecondPoll(connectedStatus);
      await Promise.resolve();
    });

    expect(screen.getByText('Connected to your Chrome')).toBeInTheDocument();
  });

  it('renders an inline error state and does not repeat identical error toasts across polls', async () => {
    vi.mocked(getExtensionBridgeStatus)
      .mockRejectedValueOnce(new Error('bridge daemon down'))
      .mockRejectedValueOnce(new Error('bridge daemon down'))
      .mockResolvedValueOnce(connectedStatus);

    render(<ExtensionBridgeSettingsSection />);

    await act(async () => {
      await Promise.resolve();
    });

    expect(
      screen.getByText('Chrome connection unavailable'),
    ).toBeInTheDocument();
    expect(screen.getByRole('alert')).toHaveTextContent('bridge daemon down');
    expect(toast.error).toHaveBeenCalledTimes(1);

    // Second 5s poll fails with the same error: inline error stays, no duplicate toast.
    await act(async () => {
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
    });

    expect(getExtensionBridgeStatus).toHaveBeenCalledTimes(2);
    expect(screen.getByRole('alert')).toHaveTextContent('bridge daemon down');
    expect(toast.error).toHaveBeenCalledTimes(1);

    // Third 5s poll succeeds: inline error clears and connected status renders.
    await act(async () => {
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
    });

    expect(screen.queryByRole('alert')).not.toBeInTheDocument();
    expect(screen.getByText('Connected to your Chrome')).toBeInTheDocument();
  });

  it('re-enables Refresh when a background poll supersedes a manual refresh', async () => {
    let resolveManual!: (value: ExtensionBridgeStatus) => void;
    let resolvePoll!: (value: ExtensionBridgeStatus) => void;
    vi.mocked(getExtensionBridgeStatus)
      .mockResolvedValueOnce(disconnectedStatus)
      .mockImplementationOnce(
        () =>
          new Promise<ExtensionBridgeStatus>((resolve) => {
            resolveManual = resolve;
          }),
      )
      .mockImplementationOnce(
        () =>
          new Promise<ExtensionBridgeStatus>((resolve) => {
            resolvePoll = resolve;
          }),
      );

    render(<ExtensionBridgeSettingsSection />);

    await act(async () => {
      await Promise.resolve();
    });

    const refresh = screen.getByRole('button', { name: 'Refresh status' });
    await act(async () => {
      refresh.click();
      await Promise.resolve();
    });
    expect(refresh).toBeDisabled();

    await act(async () => {
      vi.advanceTimersByTime(5000);
      await Promise.resolve();
    });

    await act(async () => {
      resolveManual(disconnectedStatus);
      await Promise.resolve();
    });
    await act(async () => {
      resolvePoll(connectedStatus);
      await Promise.resolve();
    });

    expect(
      screen.getByRole('button', { name: 'Refresh status' }),
    ).toBeEnabled();
    expect(screen.getByText('Connected to your Chrome')).toBeInTheDocument();
  });

  it('ignores in-flight status rejection after unmount', async () => {
    let rejectPending!: (reason?: unknown) => void;
    vi.mocked(getExtensionBridgeStatus).mockImplementationOnce(
      () =>
        new Promise<ExtensionBridgeStatus>((_resolve, reject) => {
          rejectPending = reject;
        }),
    );

    const { unmount } = render(<ExtensionBridgeSettingsSection />);
    unmount();

    await act(async () => {
      rejectPending(new Error('late failure'));
      await Promise.resolve();
    });

    expect(toast.error).not.toHaveBeenCalled();
  });
});
