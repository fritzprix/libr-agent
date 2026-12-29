import type { PendingQueueItem } from '@/models/chat';

/**
 * Pending-queue promotion helpers shared by the composer shortcut
 * (`AgentChatInput`) and the queue cards (`LayeredPendingQueue`) for #3862.
 *
 * Queue items arrive in claim order: Tier 2 (`immediate`, next LLM turn)
 * ahead of Tier 1 (`idle`, claimed when the workflow goes idle), FIFO within
 * each tier. The "next promotable" item is therefore the first Tier 1 entry
 * in array order — the oldest prompt still waiting for idle.
 */

/**
 * The oldest Tier 1 (`idle`) item in claim order, or `undefined` when the
 * queue is empty or every item is already Tier 2 (`immediate`).
 */
export function findNextPromotableItem(
  items: PendingQueueItem[],
): PendingQueueItem | undefined {
  return items.find((item) => item.tier === 'idle');
}

/**
 * Index of {@link findNextPromotableItem} within `items`, or `-1` when there
 * is no promotable item. Queue-card layouts need the depth to decide where
 * the shortcut chip renders.
 */
export function findNextPromotableIndex(items: PendingQueueItem[]): number {
  return items.findIndex((item) => item.tier === 'idle');
}

/**
 * Label of the promote shortcut: `⌘+Enter` on Apple platforms,
 * `Ctrl+Enter` everywhere else. `platform` overrides the detection so tests
 * (and any non-DOM caller) stay deterministic.
 */
export function getPromoteShortcutLabel(platform?: string): string {
  const value =
    platform ??
    (typeof navigator !== 'undefined' ? (navigator.platform ?? '') : '');
  return /mac|i(pod|phone|pad)/i.test(value) ? '⌘+Enter' : 'Ctrl+Enter';
}
