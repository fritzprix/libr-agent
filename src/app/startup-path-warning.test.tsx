import '@testing-library/jest-dom';
import { act, renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

// `translation.current` acts as the locale generation: bumping it gives
// `useTranslation` a fresh `t` identity, which re-fires effects that depend
// on `[t]` — exactly what a language switch in Settings does (#3796 G1.4).
const h = vi.hoisted(() => ({
  toastWarning: vi.fn(),
  safeInvoke: vi.fn(),
  translation: { current: 0 },
}));

vi.mock('sonner', () => ({ toast: { warning: h.toastWarning } }));
vi.mock('@/lib/backend/core', () => ({ safeInvoke: h.safeInvoke }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => `${key}#${h.translation.current}`,
  }),
}));

import { useStartupPathWarning } from './startup-path-warning';

const ONE_WARNING = [
  {
    var: 'LIBRAGENT_DATA_DIR',
    path: '/tmp/libragent-data',
    reason: 'shared_writable' as const,
  },
];

describe('useStartupPathWarning', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    h.translation.current = 0;
  });

  it('toasts once with the title and the warning lines', async () => {
    h.safeInvoke.mockResolvedValue(ONE_WARNING);

    renderHook(() => useStartupPathWarning());

    await vi.waitFor(() => expect(h.toastWarning).toHaveBeenCalledTimes(1));
    expect(h.toastWarning).toHaveBeenCalledWith(
      'startup.pathWarningTitle#0',
      expect.objectContaining({
        description: expect.anything(),
        // #3798: the toast must outlive the UI-snapshot probe cycle.
        duration: 10_000,
      }),
    );
    expect(h.safeInvoke).toHaveBeenCalledWith('get_startup_path_warnings');
  });

  it('does not re-fire the toast when the language changes', async () => {
    h.safeInvoke.mockResolvedValue(ONE_WARNING);

    const { rerender } = renderHook(() => useStartupPathWarning());
    await vi.waitFor(() => expect(h.toastWarning).toHaveBeenCalledTimes(1));

    // A locale switch hands the effect a new `t` identity.
    h.translation.current = 1;
    rerender();
    await act(async () => {});

    expect(h.toastWarning).toHaveBeenCalledTimes(1);
    expect(h.safeInvoke).toHaveBeenCalledTimes(1);
  });

  it('stays quiet when the backend reports no warnings', async () => {
    h.safeInvoke.mockResolvedValue([]);

    renderHook(() => useStartupPathWarning());

    await vi.waitFor(() => expect(h.safeInvoke).toHaveBeenCalledTimes(1));
    await act(async () => {});
    expect(h.toastWarning).not.toHaveBeenCalled();
  });

  it('stays quiet on an IPC failure and retries after a language change', async () => {
    h.safeInvoke.mockRejectedValueOnce(new Error('ipc unavailable'));

    const { rerender } = renderHook(() => useStartupPathWarning());
    await vi.waitFor(() => expect(h.safeInvoke).toHaveBeenCalledTimes(1));
    await act(async () => {});
    expect(h.toastWarning).not.toHaveBeenCalled();

    h.safeInvoke.mockResolvedValue(ONE_WARNING);
    h.translation.current = 1;
    rerender();
    await vi.waitFor(() => expect(h.toastWarning).toHaveBeenCalledTimes(1));
  });
});