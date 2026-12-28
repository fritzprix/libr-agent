import '@testing-library/jest-dom';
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
});