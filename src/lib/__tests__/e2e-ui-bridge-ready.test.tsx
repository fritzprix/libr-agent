import { cleanup, render } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { invoke } from '@tauri-apps/api/core';
import {
  E2eUiBridge,
  e2eBridgeReady,
  isE2eBridgeActive,
} from '../e2e-ui-bridge';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(() => Promise.resolve(undefined)),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(() => Promise.resolve(() => {})),
}));

vi.mock('react-router-dom', () => ({
  useNavigate: () => vi.fn(),
}));

vi.mock('@/lib/ui-scale', () => ({
  readCachedUiScale: () => 1,
}));

const invokeMock = vi.mocked(invoke);

/** Route the `e2e_ui_enabled` ping to the given answer; other commands are no-ops. */
function pingAnswers(enabled: boolean | 'never') {
  invokeMock.mockImplementation((async (cmd: string) => {
    if (cmd === 'e2e_ui_enabled') {
      if (enabled === 'never') return new Promise<never>(() => {});
      return enabled;
    }
    return undefined;
  }) as never);
}

/**
 * The readiness promise behind the #3806 G1.1 fix: `safeInvoke` awaits
 * `e2eBridgeReady()` instead of reading the still-false `bridgeActive` flag
 * when a mount-time invoke races the in-flight `e2e_ui_enabled` ping.
 */
describe('e2eBridgeReady readiness plumbing (#3806 G1.1)', () => {
  afterEach(() => {
    // Unmounting runs the effect cleanup, which resets the module-level
    // bridge state so each test starts from the dormant baseline.
    cleanup();
    invokeMock.mockReset();
  });

  it('resolves false before the bridge starts (early invokes pay no wait)', async () => {
    await expect(e2eBridgeReady()).resolves.toBe(false);
  });

  it('resolves true once the ping confirms the control plane', async () => {
    pingAnswers(true);
    render(<E2eUiBridge />);

    await expect(e2eBridgeReady()).resolves.toBe(true);
    expect(isE2eBridgeActive()).toBe(true);
  });

  it('resolves false when the ping answers false (release build)', async () => {
    pingAnswers(false);
    render(<E2eUiBridge />);

    await expect(e2eBridgeReady()).resolves.toBe(false);
    expect(isE2eBridgeActive()).toBe(false);
  });

  it('resolves false when the ping command is absent', async () => {
    invokeMock.mockImplementation((async (cmd: string) => {
      if (cmd === 'e2e_ui_enabled') throw new Error('command not found');
      return undefined;
    }) as never);
    render(<E2eUiBridge />);

    await expect(e2eBridgeReady()).resolves.toBe(false);
  });

  it('caps the wait when the ping never settles', async () => {
    vi.useFakeTimers();
    try {
      pingAnswers('never');
      render(<E2eUiBridge />);
      const pending = e2eBridgeReady();

      // The cap is 2500 ms; past it the waiter proceeds as "inactive".
      await vi.advanceTimersByTimeAsync(2600);
      await expect(pending).resolves.toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });
});