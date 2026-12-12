import { useSyncExternalStore } from 'react';
import type { SessionWorkflowStatus } from '@/models/agent-ipc';

/**
 * Single source of truth for the "waiting for an active concurrency slot"
 * display flag (#3435).
 *
 * The backend keeps an in-memory per-session flag and exposes it through
 * `agent:event` (`waitingForSlot`), `agent_list_sessions` items, and
 * `agent_open_session` responses. This module mirrors that flag into a set
 * of session ids that display surfaces subscribe to. It never writes
 * `session.status`: a stored-busy session keeps seeing `busy` for actions
 * and guards, and only the display layer derives `'queued'`.
 *
 * Cache safety: startup-cache replays and warm open-view paints must not
 * write here — only fresh backend payloads and live events do, so a stale
 * cached `waitingForSlot: true` can never resurrect after the wait ended.
 */

type Listener = () => void;

let waitingIds: ReadonlySet<string> = new Set();
const listeners = new Set<Listener>();

function emitChange(): void {
  for (const listener of listeners) {
    listener();
  }
}

function subscribe(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** True while `sessionId` is waiting for an active slot (#3435). */
export function getWaitingForSlot(sessionId: string | undefined): boolean {
  return sessionId !== undefined && waitingIds.has(sessionId);
}

/** Record or clear one session's waiting flag; no-op when unchanged. */
export function setWaitingForSlot(sessionId: string, waiting: boolean): void {
  const has = waitingIds.has(sessionId);
  if (waiting === has) {
    return;
  }
  const next = new Set(waitingIds);
  if (waiting) {
    next.add(sessionId);
  } else {
    next.delete(sessionId);
  }
  waitingIds = next;
  emitChange();
}

/**
 * Reconcile the flag set against a fresh backend list payload (#3435):
 * listed sessions take the payload's flag, sessions absent from the payload
 * keep their last known flag (the list is cursor-paginated, so absence is
 * not evidence). Only fresh (non-cache) payloads may call this.
 */
export function applyWaitingForSlotSnapshot(
  items: ReadonlyArray<{ id: string; waitingForSlot?: boolean }>,
): void {
  let changed = false;
  let next: Set<string> | null = null;
  for (const item of items) {
    const waiting = item.waitingForSlot === true;
    if (waiting === waitingIds.has(item.id)) {
      continue;
    }
    next ??= new Set(waitingIds);
    if (waiting) {
      next.add(item.id);
    } else {
      next.delete(item.id);
    }
    changed = true;
  }
  if (changed && next) {
    waitingIds = next;
    emitChange();
  }
}

/** Subscribe to one session's waiting flag (#3435). */
export function useWaitingForSlot(sessionId: string | undefined): boolean {
  return useSyncExternalStore(
    subscribe,
    () => sessionId !== undefined && waitingIds.has(sessionId),
    () => false,
  );
}

/**
 * Derive the display status from the stored status and the live waiting
 * flag (#3435). `'queued'` appears only while a stored-busy session waits
 * for an active slot; every other case returns the stored status, so
 * guards and actions keyed on `'busy'` keep seeing it.
 */
export function deriveSessionDisplayStatus(
  status: SessionWorkflowStatus,
  waiting: boolean,
): SessionWorkflowStatus {
  return status === 'busy' && waiting ? 'queued' : status;
}

/** Test-only: clear every flag between tests. */
export function resetWaitingForSlotRegistry(): void {
  if (waitingIds.size > 0) {
    waitingIds = new Set();
    emitChange();
  }
}
