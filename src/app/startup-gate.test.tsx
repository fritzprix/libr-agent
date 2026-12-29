import '@testing-library/jest-dom';
import { useEffect } from 'react';
import { act, render, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
  listen: vi.fn(),
  translation: { current: 0 },
}));

vi.mock('@/lib/backend/core', () => ({ safeInvoke: h.safeInvoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: h.listen }));
vi.mock('react-i18next', () => ({
  useTranslation: () => ({
    t: (key: string) => `${key}#${h.translation.current}`,
  }),
}));

import { StartupGate } from './startup-gate';

type Listener = (event: { payload: unknown }) => void;

function renderGate() {
  return render(
    <StartupGate>
      <div data-testid="app-children">app</div>
    </StartupGate>,
  );
}

function capturedListener(): Listener {
  const call = h.listen.mock.calls[0];
  expect(call).toBeDefined();
  return call![1] as Listener;
}

describe('StartupGate', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    h.translation.current = 0;
    h.listen.mockResolvedValue(() => {});
  });

  it('listens for startup-phase before pulling the status', async () => {
    h.safeInvoke.mockResolvedValue({ phase: 'ready', error: null });

    renderGate();

    await vi.waitFor(() => expect(screen.getByTestId('app-children')).toBeInTheDocument());
    expect(h.listen).toHaveBeenCalledWith('startup-phase', expect.any(Function));
    expect(h.safeInvoke).toHaveBeenCalledWith('get_startup_status');
  });

  it('shows the localized progress view while migrating and releases on ready', async () => {
    h.safeInvoke.mockResolvedValue({ phase: 'migrating', error: null });

    renderGate();

    await vi.waitFor(() =>
      expect(screen.getByText('startup.gate.phaseMigrating#0')).toBeInTheDocument(),
    );
    expect(screen.getByTestId('startup-gate-progress')).toBeInTheDocument();
    expect(screen.queryByTestId('app-children')).not.toBeInTheDocument();

    act(() => {
      capturedListener()({ payload: { phase: 'ready', error: null } });
    });

    expect(screen.getByTestId('app-children')).toBeInTheDocument();
    expect(screen.queryByTestId('startup-gate-progress')).not.toBeInTheDocument();
  });

  it('renders the error view with the backend title, guidance, and details', async () => {
    h.safeInvoke.mockResolvedValue({
      phase: 'error',
      error: { title: 'Database init failed', guidance: 'Check disk space.', detail: 'boom' },
    });

    renderGate();

    await vi.waitFor(() =>
      expect(screen.getByTestId('startup-gate-error')).toBeInTheDocument(),
    );
    expect(screen.getByText('Database init failed')).toBeInTheDocument();
    expect(screen.getByText('Check disk space.')).toBeInTheDocument();
    expect(screen.getByText('startup.gate.errorDetails#0')).toBeInTheDocument();
    expect(screen.getByText('boom')).toBeInTheDocument();
    expect(screen.queryByTestId('app-children')).not.toBeInTheDocument();
  });

  it('fails open to the children when the pull rejects (non-Tauri)', async () => {
    h.safeInvoke.mockRejectedValue(new Error('invoke unavailable'));

    renderGate();

    await vi.waitFor(() => expect(screen.getByTestId('app-children')).toBeInTheDocument());
    expect(screen.queryByTestId('startup-gate-progress')).not.toBeInTheDocument();
    expect(screen.queryByTestId('startup-gate-error')).not.toBeInTheDocument();
  });

  it('ignores late events after a terminal phase (terminal guard)', async () => {
    h.safeInvoke.mockResolvedValue({ phase: 'ready', error: null });

    renderGate();

    await vi.waitFor(() => expect(screen.getByTestId('app-children')).toBeInTheDocument());

    // A reconnect republishing an old phase must not reopen the gate.
    act(() => {
      capturedListener()({ payload: { phase: 'migrating', error: null } });
    });

    expect(screen.getByTestId('app-children')).toBeInTheDocument();
    expect(screen.queryByTestId('startup-gate-progress')).not.toBeInTheDocument();
  });

  it('relabels the progress view when the backend advances a phase', async () => {
    h.safeInvoke.mockResolvedValue({ phase: 'encrypting_db', error: null });

    renderGate();

    await vi.waitFor(() =>
      expect(screen.getByText('startup.gate.phaseEncryptingDb#0')).toBeInTheDocument(),
    );

    act(() => {
      capturedListener()({ payload: { phase: 'backing_up', error: null } });
    });

    expect(screen.getByText('startup.gate.phaseBackingUp#0')).toBeInTheDocument();
  });

  // #3853: the app-control bridge that applies `op: reload` lives in the app
  // shell, so it is unmounted while the gate holds the window. The gate must
  // handle the reload op itself, or a `ui/reload` step issued from a gate
  // view (e.g. the error-gate snapshot screen) never reloads the page.
  it('handles the app-control reload op while the gate holds the view', async () => {
    h.safeInvoke.mockResolvedValue({ phase: 'migrating', error: null });

    // jsdom's location.reload is non-configurable, so the whole location
    // object is swapped for a prototype-chained stub (same pattern as
    // AgentChatViewSessionStates.test.tsx).
    const reload = vi.fn();
    const descriptor = Object.getOwnPropertyDescriptor(window, 'location');
    const stub = Object.create(window.location);
    Object.defineProperty(stub, 'reload', {
      value: reload,
      writable: true,
      configurable: true,
      enumerable: true,
    });
    Object.defineProperty(window, 'location', {
      configurable: true,
      writable: true,
      value: stub,
    });

    try {
      window.localStorage.setItem('stale-key', 'stale');
      renderGate();

      await vi.waitFor(() =>
        expect(screen.getByTestId('startup-gate-progress')).toBeInTheDocument(),
      );

      const call = h.listen.mock.calls.find(
        (entry) => entry[0] === 'libragent:app-control',
      );
      expect(call).toBeDefined();
      const appControlListener = call![1] as Listener;

      // A non-reload op must not reload the page.
      act(() => {
        appControlListener({ payload: { op: 'navigate', path: '/agent' } });
      });
      expect(reload).not.toHaveBeenCalled();

      act(() => {
        appControlListener({ payload: { op: 'reload', clearStorage: true } });
      });
      expect(reload).toHaveBeenCalledTimes(1);
      expect(window.localStorage.getItem('stale-key')).toBeNull();
    } finally {
      Object.defineProperty(window, 'location', descriptor!);
    }
  });

  // #3856 G1.2: children invoke on mount — SettingsProvider's `list_settings`
  // hits the repositories OnceLock that a fatal DB error never initializes.
  // While the gate holds in any non-ready phase, children must not mount.
  it('does not mount the children while the gate holds (pending, migrating, error)', async () => {
    const mounts: string[] = [];
    function ChildThatInvokesOnMount() {
      useEffect(() => {
        mounts.push('mount');
        void h.safeInvoke('list_settings');
        return () => {
          mounts.push('unmount');
        };
      }, []);
      return <div data-testid="app-children">app</div>;
    }

    // Hold the pull unsettled: with `status === null` the gate renders
    // nothing (S1.1) and no child mounts.
    let settle: ((value: { phase: string; error: null }) => void) | null = null;
    h.safeInvoke.mockImplementation(
      () =>
        new Promise<{ phase: string; error: null }>((resolve) => {
          settle = resolve;
        }),
    );

    render(
      <StartupGate>
        <ChildThatInvokesOnMount />
      </StartupGate>,
    );

    await vi.waitFor(() => expect(settle).not.toBeNull());
    expect(screen.queryByTestId('app-children')).not.toBeInTheDocument();
    expect(screen.queryByTestId('startup-gate-progress')).not.toBeInTheDocument();

    // Advancing to `migrating` keeps the child unmounted.
    act(() => {
      settle!({ phase: 'migrating', error: null });
    });
    await vi.waitFor(() =>
      expect(screen.getByTestId('startup-gate-progress')).toBeInTheDocument(),
    );
    expect(screen.queryByTestId('app-children')).not.toBeInTheDocument();

    // The terminal `error` phase keeps the child unmounted too.
    act(() => {
      capturedListener()({
        payload: { phase: 'error', error: { title: 'T', guidance: 'G', detail: 'D' } },
      });
    });
    expect(screen.getByTestId('startup-gate-error')).toBeInTheDocument();
    expect(screen.queryByTestId('app-children')).not.toBeInTheDocument();
    expect(mounts).toEqual([]);
    // The only invoke the gate made is its own status pull — the child's
    // mount-time `list_settings` never fired.
    expect(h.safeInvoke.mock.calls.map((call) => call[0])).toEqual([
      'get_startup_status',
    ]);
  });

  // #3856 G1.2: once the backend reports `ready` the children mount — and
  // their mount-time invokes now run against initialized repositories.
  it('mounts the children after ready and their mount-time invoke fires', async () => {
    const mounts: string[] = [];
    function ChildThatInvokesOnMount() {
      useEffect(() => {
        mounts.push('mount');
        void h.safeInvoke('list_settings');
        return () => {
          mounts.push('unmount');
        };
      }, []);
      return <div data-testid="app-children">app</div>;
    }

    h.safeInvoke.mockResolvedValue({ phase: 'ready', error: null });

    render(
      <StartupGate>
        <ChildThatInvokesOnMount />
      </StartupGate>,
    );

    await vi.waitFor(() =>
      expect(screen.getByTestId('app-children')).toBeInTheDocument(),
    );
    expect(mounts).toEqual(['mount']);
    expect(h.safeInvoke.mock.calls.map((call) => call[0])).toContain('list_settings');
  });
});