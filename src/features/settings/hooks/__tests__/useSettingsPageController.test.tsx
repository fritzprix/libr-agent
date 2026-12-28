import { useMemo, useState, type ReactNode } from 'react';
import { act, renderHook } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { toast } from 'sonner';
import { SettingsContext, type Settings } from '@/context/SettingsContext';
import { TestSettingsProvider } from '@/test/fixtures/TestSettingsProvider';
import { TEST_SETTINGS } from '@/test/fixtures/settings';
import { useSettingsPageController } from '../useSettingsPageController';

vi.mock('sonner', () => ({
  toast: {
    success: vi.fn(),
    info: vi.fn(),
    warning: vi.fn(),
    error: vi.fn(),
  },
}));

vi.mock('swr', () => ({
  mutate: vi.fn().mockResolvedValue(undefined),
}));

function wrapper({ children }: { children: ReactNode }) {
  return (
    <MemoryRouter>
      <TestSettingsProvider>{children}</TestSettingsProvider>
    </MemoryRouter>
  );
}

/**
 * Settings provider whose `update` actually applies the new globals, so a
 * save round-trips and the form becomes clean. TestSettingsProvider's
 * `update` is a no-op — fine for toast tests, useless for dirty-state
 * tests.
 */
function StatefulSettingsProvider({ children }: { children: ReactNode }) {
  const [value, setValue] = useState(TEST_SETTINGS);
  const context = useMemo(
    () => ({
      value,
      update: async (next: Partial<Settings>) => {
        setValue((prev) => ({ ...prev, ...next }));
      },
      reload: async () => {},
      isLoading: false,
      error: null,
    }),
    [value],
  );
  return (
    <SettingsContext.Provider value={context}>
      {children}
    </SettingsContext.Provider>
  );
}

function statefulWrapper({ children }: { children: ReactNode }) {
  return (
    <MemoryRouter>
      <StatefulSettingsProvider>{children}</StatefulSettingsProvider>
    </MemoryRouter>
  );
}

describe('useSettingsPageController handleSave toast', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  it('shows only the success toast when no restart is required', async () => {
    const { result } = renderHook(() => useSettingsPageController(), {
      wrapper,
    });

    act(() => {
      result.current.updateAdvanced('diffContextLines', 99);
    });

    let saved = false;
    await act(async () => {
      saved = await result.current.handleSave();
    });

    expect(saved).toBe(true);
    expect(toast.success).toHaveBeenCalledTimes(1);
    expect(toast.success).toHaveBeenCalledWith('Settings saved successfully');
    expect(toast.info).not.toHaveBeenCalled();
    expect(toast.warning).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('shows one saved toast with the restart action when a restart is required', async () => {
    const { result } = renderHook(() => useSettingsPageController(), {
      wrapper,
    });

    act(() => {
      result.current.updateAdvanced('maxConcurrentActiveProcesses', 99);
    });
    expect(result.current.restartRequiredSettingsChanged).toBe(true);

    let saved = false;
    await act(async () => {
      saved = await result.current.handleSave();
    });

    expect(saved).toBe(true);
    expect(toast.success).toHaveBeenCalledTimes(1);
    expect(toast.success).toHaveBeenCalledWith(
      'Settings saved. Some settings are applied after restarting the app.',
      expect.objectContaining({
        action: expect.objectContaining({
          label: 'Restart now',
          onClick: expect.any(Function),
        }),
      }),
    );
    expect(toast.info).not.toHaveBeenCalled();
    expect(toast.warning).not.toHaveBeenCalled();
    expect(toast.error).not.toHaveBeenCalled();
  });

  it('prompts while the form is dirty and stays clean right after a save', async () => {
    const { result } = renderHook(() => useSettingsPageController(), {
      wrapper: statefulWrapper,
    });

    const dispatchBeforeUnload = () => {
      const event = new Event('beforeunload', { cancelable: true });
      window.dispatchEvent(event);
      return event.defaultPrevented;
    };

    act(() => {
      result.current.updateAdvanced('diffContextLines', 99);
    });
    expect(result.current.isDirty).toBe(true);
    // Dirty form: leaving the page must prompt.
    expect(dispatchBeforeUnload()).toBe(true);

    let saved = false;
    await act(async () => {
      saved = await result.current.handleSave();
    });
    expect(saved).toBe(true);
    expect(result.current.isDirty).toBe(false);

    // The saved state must not raise a stale confirm dialog when a
    // navigation starts right away — an E2E `reload:` fired in the same
    // tick as the save toast, or a user clicking "leave page" immediately
    // after saving. The isDirtyRef sync therefore runs in a layout effect
    // (with the commit), not a passive one (after paint): a passive lag let
    // beforeunload see a stale `true` and stall the reload under headless
    // WebKitGTK (#3836 UI-snapshot wedge). jsdom flushes both effect kinds
    // at act exit, so this pins the handler contract; the layout-vs-passive
    // timing itself is proven by the UI-snapshot runner — the fail+reload
    // right after the save toast wedged 2/2 on the passive sync and is
    // green with the layout sync.
    expect(dispatchBeforeUnload()).toBe(false);
  });
});
