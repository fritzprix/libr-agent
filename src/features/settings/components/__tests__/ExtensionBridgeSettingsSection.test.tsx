import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import {
  cleanup,
  render,
  screen,
  waitFor,
  fireEvent,
} from '@testing-library/react';

import * as browserBackend from '@/lib/backend/browser';
import { ExtensionBridgeSettingsSection } from '../ExtensionBridgeSettingsSection';

vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string, fallback?: string) => fallback ?? key,
  }),
}));

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    error: vi.fn(),
    info: vi.fn(),
  },
}));

vi.mock('@/lib/backend/browser', () => ({
  getExtensionBridgeStatus: vi.fn(),
  getExtensionUnpackedPath: vi.fn(),
}));

vi.mock('@/lib/backend/utils', () => ({
  openExternalUrl: vi.fn(),
}));

const CONNECTED_STATUS = {
  connected: true,
  port: 1234,
  tokenHint: 'abc…',
  backendMode: 'webview-bridge',
};

describe('ExtensionBridgeSettingsSection', () => {
  const statusSpy = vi.mocked(browserBackend.getExtensionBridgeStatus);
  const pathSpy = vi.mocked(browserBackend.getExtensionUnpackedPath);

  beforeEach(() => {
    vi.clearAllMocks();
    statusSpy.mockResolvedValue(CONNECTED_STATUS);
    pathSpy.mockResolvedValue('C:\\app-data\\chrome-extension');
  });

  afterEach(() => {
    // Unmount with the same timer mode the test ran under, before restoring
    // real timers, so no 5-second poll can outlive the test.
    cleanup();
    vi.useRealTimers();
  });

  it('polls only the Chrome status on mount and never looks up the folder', async () => {
    vi.useFakeTimers();

    render(<ExtensionBridgeSettingsSection />);
    await vi.advanceTimersByTimeAsync(0);

    expect(statusSpy.mock.calls.length).toBeGreaterThan(0);
    expect(pathSpy).not.toHaveBeenCalled();

    // More 5-second status polls run; the folder lookup stays out of them
    // (#3109: no per-poll invoke, no ERROR log spam).
    await vi.advanceTimersByTimeAsync(10000);

    expect(statusSpy.mock.calls.length).toBeGreaterThan(1);
    expect(pathSpy).not.toHaveBeenCalled();
  });

  it('looks the folder up only when Advanced opens and shows its error there', async () => {
    pathSpy.mockRejectedValue(
      new Error(
        'Could not locate chrome-extension/ (expected next to the repo or app resources)',
      ),
    );

    render(<ExtensionBridgeSettingsSection />);

    // Advanced is closed: no lookup, and the error is not rendered.
    expect(pathSpy).not.toHaveBeenCalled();
    expect(screen.queryByText(/Could not locate chrome-extension/)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Show advanced/i }));

    await waitFor(() => {
      expect(pathSpy).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(
        screen.getByText(/Could not locate chrome-extension/),
      ).toBeInTheDocument();
    });
  });

  it('shows the resolved folder path under Advanced without an error', async () => {
    render(<ExtensionBridgeSettingsSection />);

    expect(screen.queryByText(/chrome-extension/)).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Show advanced/i }));

    await waitFor(() => {
      expect(pathSpy).toHaveBeenCalledTimes(1);
    });
    await waitFor(() => {
      expect(screen.getByText(/chrome-extension/)).toBeInTheDocument();
    });
    expect(screen.queryByText(/Could not locate chrome-extension/)).toBeNull();
  });
});
