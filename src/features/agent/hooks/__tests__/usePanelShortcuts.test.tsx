import { act, render, renderHook } from '@testing-library/react';
import type { ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  AgentPanelsProvider,
  useAgentPanels,
  type AgentPanelsContextValue,
} from '@/context/AgentPanelsContext';
import {
  isDialogOpen,
  isEditableKeyboardTarget,
  resolvePanelShortcut,
  resolveShellToggleShortcut,
  usePanelShortcuts,
} from '../usePanelShortcuts';

const mockTrackShortcutUsed = vi.fn();

vi.mock('@/lib/analytics', () => ({
  trackShortcutUsed: (...args: unknown[]) => mockTrackShortcutUsed(...args),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => ({
    info: vi.fn(),
    debug: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
  }),
}));

function wrapper({ children }: { children: ReactNode }) {
  return <AgentPanelsProvider>{children}</AgentPanelsProvider>;
}

function dispatchShortcut(
  key: string,
  options: {
    metaKey?: boolean;
    ctrlKey?: boolean;
    shiftKey?: boolean;
    altKey?: boolean;
    target?: EventTarget;
  } = {},
) {
  const event = new KeyboardEvent('keydown', {
    key,
    bubbles: true,
    cancelable: true,
    metaKey: options.metaKey ?? true,
    ctrlKey: options.ctrlKey ?? false,
    shiftKey: options.shiftKey ?? true,
    altKey: options.altKey ?? false,
  });

  if (options.target) {
    Object.defineProperty(event, 'target', {
      value: options.target,
      configurable: true,
    });
  }

  document.dispatchEvent(event);
  return event;
}

/** Appends an open modal dialog node to the document body. */
function appendDialog(attrs: Record<string, string> = {}): HTMLElement {
  const dialog = document.createElement('div');
  dialog.setAttribute('role', 'dialog');
  for (const [name, value] of Object.entries(attrs)) {
    dialog.setAttribute(name, value);
  }
  document.body.appendChild(dialog);
  return dialog;
}

function PanelShortcutsHarness() {
  usePanelShortcuts();
  return null;
}

/** Renders the shortcuts hook plus a probe that captures the panels state. */
function renderWithShellProbe() {
  const panelsRef: { current: AgentPanelsContextValue | undefined } = {
    current: undefined,
  };

  function PanelsProbe() {
    panelsRef.current = useAgentPanels();
    return null;
  }

  render(
    <AgentPanelsProvider>
      <PanelsProbe />
      <PanelShortcutsHarness />
    </AgentPanelsProvider>,
  );

  return panelsRef;
}

describe('resolvePanelShortcut / isEditableKeyboardTarget', () => {
  it('maps Cmd+Shift+J/P/U to panels and ignores W', () => {
    expect(
      resolvePanelShortcut(
        new KeyboardEvent('keydown', {
          key: 'j',
          metaKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe('processes');
    expect(
      resolvePanelShortcut(
        new KeyboardEvent('keydown', {
          key: 'p',
          metaKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe('planning');
    expect(
      resolvePanelShortcut(
        new KeyboardEvent('keydown', {
          key: 'u',
          ctrlKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe('workspace');
    expect(
      resolvePanelShortcut(
        new KeyboardEvent('keydown', {
          key: 'w',
          metaKey: true,
          shiftKey: true,
        }),
      ),
    ).toBeNull();
  });

  it('ignores shortcuts while focus is in an editable field', () => {
    const input = document.createElement('input');
    document.body.appendChild(input);

    const event = new KeyboardEvent('keydown', {
      key: 'j',
      metaKey: true,
      shiftKey: true,
      bubbles: true,
    });
    Object.defineProperty(event, 'target', { value: input });

    expect(isEditableKeyboardTarget(input)).toBe(true);
    expect(resolvePanelShortcut(event)).toBeNull();

    input.remove();
  });
});

describe('resolveShellToggleShortcut / isDialogOpen', () => {
  it('maps Cmd/Ctrl+Shift+K to the shell toggle and ignores other combos', () => {
    expect(
      resolveShellToggleShortcut(
        new KeyboardEvent('keydown', {
          key: 'k',
          metaKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe(true);
    expect(
      resolveShellToggleShortcut(
        new KeyboardEvent('keydown', {
          key: 'k',
          ctrlKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe(true);
    // No modifier.
    expect(
      resolveShellToggleShortcut(
        new KeyboardEvent('keydown', { key: 'k', shiftKey: true }),
      ),
    ).toBe(false);
    // Not the toggle key.
    expect(
      resolveShellToggleShortcut(
        new KeyboardEvent('keydown', {
          key: 'j',
          metaKey: true,
          shiftKey: true,
        }),
      ),
    ).toBe(false);
  });

  it('isDialogOpen detects an open dialog and ignores closed ones', () => {
    expect(isDialogOpen()).toBe(false);

    const dialog = appendDialog();
    expect(isDialogOpen()).toBe(true);

    dialog.setAttribute('data-state', 'closed');
    expect(isDialogOpen()).toBe(false);

    dialog.setAttribute('aria-hidden', 'true');
    dialog.setAttribute('data-state', 'open');
    expect(isDialogOpen()).toBe(false);

    dialog.remove();
    expect(isDialogOpen()).toBe(false);
  });
});

describe('usePanelShortcuts', () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  afterEach(() => {
    document.body.innerHTML = '';
  });

  it('opens the processes panel and tracks analytics on Cmd+Shift+J', () => {
    renderHook(() => usePanelShortcuts(), { wrapper });

    act(() => {
      dispatchShortcut('j');
    });

    expect(mockTrackShortcutUsed).toHaveBeenCalledWith(
      'processes',
      'Cmd+Shift+J',
    );
  });

  it('does not fire when typing in a textarea', () => {
    renderHook(() => usePanelShortcuts(), { wrapper });

    const textarea = document.createElement('textarea');
    document.body.appendChild(textarea);

    act(() => {
      dispatchShortcut('p', { target: textarea });
    });

    expect(mockTrackShortcutUsed).not.toHaveBeenCalled();
  });

  it('removes the listener on unmount', () => {
    const { unmount } = renderHook(() => usePanelShortcuts(), { wrapper });
    unmount();

    act(() => {
      dispatchShortcut('u');
    });

    expect(mockTrackShortcutUsed).not.toHaveBeenCalled();
  });

  it('toggles the shell open and closed with Cmd+Shift+K', () => {
    const panelsRef = renderWithShellProbe();

    act(() => {
      dispatchShortcut('k');
    });

    expect(panelsRef.current?.isShellOpen()).toBe(true);
    expect(mockTrackShortcutUsed).toHaveBeenCalledWith('shell', 'Cmd+Shift+K');

    act(() => {
      dispatchShortcut('k');
    });

    expect(panelsRef.current?.isShellOpen()).toBe(false);
  });

  it('toggles the shell with Ctrl+Shift+K', () => {
    const panelsRef = renderWithShellProbe();

    act(() => {
      dispatchShortcut('k', { metaKey: false, ctrlKey: true });
    });

    expect(panelsRef.current?.isShellOpen()).toBe(true);
  });

  it('does not toggle the shell while typing in a textarea', () => {
    const panelsRef = renderWithShellProbe();

    const textarea = document.createElement('textarea');
    document.body.appendChild(textarea);

    act(() => {
      dispatchShortcut('k', { target: textarea });
    });

    expect(mockTrackShortcutUsed).not.toHaveBeenCalled();
    expect(panelsRef.current?.isShellOpen()).toBe(false);
  });

  it('ignores panel shortcuts while a dialog is open', () => {
    const dialog = appendDialog();
    renderHook(() => usePanelShortcuts(), { wrapper });

    act(() => {
      dispatchShortcut('j');
      dispatchShortcut('u');
    });

    expect(mockTrackShortcutUsed).not.toHaveBeenCalled();

    dialog.remove();
  });

  it('ignores the shell toggle while a dialog is open', () => {
    const dialog = appendDialog();
    const panelsRef = renderWithShellProbe();

    act(() => {
      dispatchShortcut('k');
    });

    expect(mockTrackShortcutUsed).not.toHaveBeenCalled();
    expect(panelsRef.current?.isShellOpen()).toBe(false);

    dialog.remove();
  });

  it('does not block shortcuts when the only dialog is closed', () => {
    const dialog = appendDialog({ 'data-state': 'closed' });
    renderHook(() => usePanelShortcuts(), { wrapper });

    act(() => {
      dispatchShortcut('j');
    });

    expect(mockTrackShortcutUsed).toHaveBeenCalledWith(
      'processes',
      'Cmd+Shift+J',
    );

    dialog.remove();
  });
});