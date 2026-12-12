import { act, renderHook } from '@testing-library/react';
import { afterEach, describe, expect, it } from 'vitest';
import {
  applyWaitingForSlotSnapshot,
  deriveSessionDisplayStatus,
  getWaitingForSlot,
  resetWaitingForSlotRegistry,
  setWaitingForSlot,
  useWaitingForSlot,
} from '../waiting-slot';

describe('waiting-slot registry (#3435)', () => {
  afterEach(() => {
    resetWaitingForSlotRegistry();
  });

  it('records and clears the waiting flag', () => {
    expect(getWaitingForSlot('s1')).toBe(false);
    expect(getWaitingForSlot(undefined)).toBe(false);

    setWaitingForSlot('s1', true);
    expect(getWaitingForSlot('s1')).toBe(true);

    setWaitingForSlot('s1', false);
    expect(getWaitingForSlot('s1')).toBe(false);
  });

  it('notifies subscribers on flag changes only', () => {
    setWaitingForSlot('s1', true);
    const { result } = renderHook(() => useWaitingForSlot('s1'));
    expect(result.current).toBe(true);

    // Unchanged writes must not re-render or flip the value.
    act(() => {
      setWaitingForSlot('s1', true);
    });
    expect(result.current).toBe(true);

    act(() => {
      setWaitingForSlot('s1', false);
    });
    expect(result.current).toBe(false);
  });

  it('snapshot takes listed flags and keeps absent sessions', () => {
    setWaitingForSlot('listed', false);
    setWaitingForSlot('absent-waiting', true);

    applyWaitingForSlotSnapshot([
      { id: 'listed', waitingForSlot: true },
      { id: 'fresh', waitingForSlot: undefined },
    ]);

    expect(getWaitingForSlot('listed')).toBe(true);
    expect(getWaitingForSlot('fresh')).toBe(false);
    // The list is cursor-paginated: absence from one page is not evidence.
    expect(getWaitingForSlot('absent-waiting')).toBe(true);
  });

  it('snapshot reconciles a listed session back to false', () => {
    setWaitingForSlot('listed', true);
    applyWaitingForSlotSnapshot([{ id: 'listed', waitingForSlot: false }]);
    expect(getWaitingForSlot('listed')).toBe(false);
  });

  it('derives queued only for a stored-busy waiting session', () => {
    expect(deriveSessionDisplayStatus('busy', true)).toBe('queued');
    expect(deriveSessionDisplayStatus('busy', false)).toBe('busy');
    expect(deriveSessionDisplayStatus('queued', false)).toBe('queued');
    expect(deriveSessionDisplayStatus('idle', true)).toBe('idle');
    expect(deriveSessionDisplayStatus('paused', true)).toBe('paused');
    expect(deriveSessionDisplayStatus('error', true)).toBe('error');
  });
});