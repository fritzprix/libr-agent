import { describe, expect, it } from 'vitest';

import type { PendingQueueItem } from '@/models/chat';
import {
  findNextPromotableIndex,
  findNextPromotableItem,
  getPromoteShortcutLabel,
} from '../pending-queue-helpers';

function queued(
  id: string,
  tier: PendingQueueItem['tier'],
): PendingQueueItem {
  return {
    message: { id } as PendingQueueItem['message'],
    tier,
  };
}

describe('findNextPromotableItem', () => {
  it('returns undefined for an empty queue', () => {
    expect(findNextPromotableItem([])).toBeUndefined();
  });

  it('returns undefined when every item is already Tier 2', () => {
    const items = [queued('m1', 'immediate'), queued('m2', 'immediate')];
    expect(findNextPromotableItem(items)).toBeUndefined();
  });

  it('skips Tier 2 items and returns the oldest Tier 1 item', () => {
    // Claim order: Tier 2 ahead of Tier 1, FIFO within each tier.
    const items = [
      queued('m1', 'immediate'),
      queued('m2', 'idle'),
      queued('m3', 'idle'),
    ];
    expect(findNextPromotableItem(items)).toBe(items[1]);
  });

  it('returns the front item when it is Tier 1', () => {
    const items = [queued('m1', 'idle'), queued('m2', 'immediate')];
    expect(findNextPromotableItem(items)).toBe(items[0]);
  });
});

describe('findNextPromotableIndex', () => {
  it('returns -1 for an empty queue', () => {
    expect(findNextPromotableIndex([])).toBe(-1);
  });

  it('returns -1 when every item is already Tier 2', () => {
    expect(
      findNextPromotableIndex([queued('m1', 'immediate')]),
    ).toBe(-1);
  });

  it('returns the claim-order index of the oldest Tier 1 item', () => {
    const items = [
      queued('m1', 'immediate'),
      queued('m2', 'idle'),
      queued('m3', 'idle'),
    ];
    expect(findNextPromotableIndex(items)).toBe(1);
  });
});

describe('getPromoteShortcutLabel', () => {
  it('returns ⌘+Enter on macOS', () => {
    expect(getPromoteShortcutLabel('MacIntel')).toBe('⌘+Enter');
    expect(getPromoteShortcutLabel('macOS')).toBe('⌘+Enter');
  });

  it('returns ⌘+Enter on iOS/iPadOS platforms', () => {
    expect(getPromoteShortcutLabel('iPhone')).toBe('⌘+Enter');
    expect(getPromoteShortcutLabel('iPad')).toBe('⌘+Enter');
    expect(getPromoteShortcutLabel('iPod')).toBe('⌘+Enter');
  });

  it('returns Ctrl+Enter elsewhere', () => {
    expect(getPromoteShortcutLabel('Win32')).toBe('Ctrl+Enter');
    expect(getPromoteShortcutLabel('Linux x86_64')).toBe('Ctrl+Enter');
    expect(getPromoteShortcutLabel('')).toBe('Ctrl+Enter');
  });

  it('falls back to navigator.platform when no platform is given', () => {
    // jsdom exposes navigator.platform; the helper must not throw and must
    // return one of the two labels.
    const label = getPromoteShortcutLabel();
    expect(['⌘+Enter', 'Ctrl+Enter']).toContain(label);
  });
});