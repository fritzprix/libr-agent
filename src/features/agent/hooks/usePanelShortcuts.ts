/**
 * Keyboard shortcuts for opening agent panels.
 *
 *   Cmd/Ctrl + Shift + J → Processes
 *   Cmd/Ctrl + Shift + P → Planning
 *   Cmd/Ctrl + Shift + U → Workspace
 *   Cmd/Ctrl + Shift + K → Toggle the panel shell (open/close)
 *
 * Workspace uses U (not W) to avoid browser "close window" (Ctrl/Cmd+Shift+W).
 *
 * Shortcuts are ignored while a modal dialog ([role="dialog"]) is open, so
 * panel state never changes behind a modal (#3576).
 */

import { useCallback, useEffect } from 'react';
import {
  useAgentPanels,
  type AgentPanelId,
} from '@/context/AgentPanelsContext';
import { trackShortcutUsed } from '@/lib/analytics';
import { getLogger } from '@/lib/logger';

const logger = getLogger('usePanelShortcuts');

/** Exported for unit tests. */
export const PANEL_SHORTCUT_MAP: Record<string, AgentPanelId> = {
  j: 'processes',
  p: 'planning',
  u: 'workspace',
};

/** Key that toggles the whole panel shell open/closed. */
export const SHELL_TOGGLE_KEY = 'k';

/**
 * Open-modal selector shared with AgentChatInput. Radix Dialog/Sheet content
 * carries role="dialog"; aria-hidden and data-state="closed" mark nodes that
 * are mounted but not actually open (close animations, hidden layers).
 */
const OPEN_DIALOG_SELECTOR =
  '[role="dialog"]:not([aria-hidden="true"]):not([data-state="closed"]), [role="alertdialog"]:not([aria-hidden="true"]):not([data-state="closed"])';

/** True when a modal dialog is currently open in the document. */
export function isDialogOpen(): boolean {
  if (typeof document === 'undefined') {
    return false;
  }

  return document.querySelector(OPEN_DIALOG_SELECTOR) !== null;
}

/** True when the event target is a text field or other editable surface. */
export function isEditableKeyboardTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) {
    return false;
  }

  if (target.isContentEditable) {
    return true;
  }

  const tag = target.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') {
    return true;
  }

  return target.closest('[contenteditable="true"]') !== null;
}

/** True when the event carries the Cmd/Ctrl+Shift modifier combo without Alt. */
function hasShortcutModifiers(event: KeyboardEvent): boolean {
  const modifier = event.metaKey || event.ctrlKey;
  return Boolean(modifier) && event.shiftKey && !event.altKey;
}

/**
 * Resolve a panel id from a keyboard event, or null if it is not a panel shortcut.
 */
export function resolvePanelShortcut(
  event: KeyboardEvent,
): AgentPanelId | null {
  if (!hasShortcutModifiers(event)) {
    return null;
  }

  if (isEditableKeyboardTarget(event.target)) {
    return null;
  }

  return PANEL_SHORTCUT_MAP[event.key.toLowerCase()] ?? null;
}

/**
 * True when the event is the shell toggle shortcut (Cmd/Ctrl+Shift+K).
 */
export function resolveShellToggleShortcut(event: KeyboardEvent): boolean {
  if (!hasShortcutModifiers(event)) {
    return false;
  }

  if (isEditableKeyboardTarget(event.target)) {
    return false;
  }

  return event.key.toLowerCase() === SHELL_TOGGLE_KEY;
}

export function usePanelShortcuts(): void {
  const { openPanel, toggleShell } = useAgentPanels();

  const handleKeyDown = useCallback(
    (event: KeyboardEvent) => {
      // A modal dialog owns the keyboard while it is open; panels must not
      // change state behind it (#3576).
      if (isDialogOpen()) {
        return;
      }

      if (resolveShellToggleShortcut(event)) {
        event.preventDefault();
        const shortcut = 'Cmd+Shift+K';
        logger.info('Panel shortcut activated', {
          panel: 'shell-toggle',
          shortcut,
        });

        toggleShell();
        trackShortcutUsed('shell', shortcut);
        return;
      }

      const panelId = resolvePanelShortcut(event);
      if (!panelId) {
        return;
      }

      event.preventDefault();
      const shortcut = `Cmd+Shift+${event.key.toUpperCase()}`;
      logger.info('Panel shortcut activated', { panel: panelId, shortcut });

      openPanel(panelId);
      trackShortcutUsed(panelId, shortcut);
    },
    [openPanel, toggleShell],
  );

  useEffect(() => {
    document.addEventListener('keydown', handleKeyDown);

    return () => {
      document.removeEventListener('keydown', handleKeyDown);
    };
  }, [handleKeyDown]);
}
