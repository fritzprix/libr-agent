import { useMemo, useState } from 'react';
import { Clock, Loader2, Undo2, X, Zap } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import type { TFunction } from 'i18next';
import { toast } from 'sonner';
import { cn } from '@/lib/utils';
import { getLogger } from '@/lib/logger';
import { extractTextContent } from '@/lib/message-utils';
import type {
  Message,
  PendingQueueItem,
  PendingQueueTier,
} from '@/models/chat';
import { Button } from '@/components/ui';
import {
  findNextPromotableIndex,
  getPromoteShortcutLabel,
} from './pending-queue-helpers';

const logger = getLogger('LayeredPendingQueue');

interface LayeredPendingQueueProps {
  items?: PendingQueueItem[];
  onCancel: (messageId: string) => void | Promise<void>;
  /**
   * Promote/demote a queued prompt between waiting tiers (#3804). Omitted
   * renders the queue read-only. Rethrows on failure; the component toasts.
   */
  onSetTier?: (
    messageId: string,
    tier: PendingQueueTier,
  ) => void | Promise<void>;
  disabled?: boolean;
}

function previewText(message: Message, t: TFunction): string {
  const text = extractTextContent(message).trim();
  if (text.length > 0) {
    return text;
  }
  const attachmentCount = message.attachments?.length ?? 0;
  if (attachmentCount > 0) {
    return t('agent.pendingQueue.attachmentCount', '{{count}} attachments', {
      count: attachmentCount,
    });
  }
  return t('agent.pendingQueue.queuedPrompt', 'Queued prompt');
}

/**
 * Tiered waiting prompts stacked above the chat input (#3804).
 * Items arrive in claim order: Tier 2 (`immediate`, next LLM turn) ahead of
 * Tier 1 (`idle`, claimed when the current workflow finishes), FIFO within
 * each tier. Depth 0 = next to run (front). Higher depth = later in the queue.
 */
export function LayeredPendingQueue({
  items = [],
  onCancel,
  onSetTier,
  disabled = false,
}: LayeredPendingQueueProps) {
  const { t } = useTranslation();
  const [expanded, setExpanded] = useState(false);
  const [cancellingId, setCancellingId] = useState<string | null>(null);
  const [tierUpdatingId, setTierUpdatingId] = useState<string | null>(null);

  const visibleItems = useMemo(() => items.slice(0, 5), [items]);

  // #3862: index of the oldest Tier 1 item — the Ctrl/⌘+Enter promotion
  // target — and the platform-correct shortcut label for the chip. `-1`
  // means read-only queue or nothing promotable (empty / all Tier 2).
  const targetIndex = useMemo(
    () => (onSetTier ? findNextPromotableIndex(items) : -1),
    [items, onSetTier],
  );
  const promoteShortcutLabel = useMemo(() => getPromoteShortcutLabel(), []);

  if (visibleItems.length === 0) {
    return null;
  }

  // #3862: amber kbd chip announcing the promote shortcut. `positionNumber`
  // renders the collapsed-stack fallback form ("#N next to run"); without it
  // the chip sits on the target card itself ("Ctrl+Enter next to run").
  // aria-hidden so screen readers do not hear it over the card labels.
  const renderPromoteChip = (positionNumber?: number) => (
    <span
      aria-hidden="true"
      data-testid="promote-chip"
      className="inline-flex items-center gap-1 rounded border border-amber-500/30 bg-amber-500/10 px-1 py-px text-[9px] font-medium normal-case tracking-normal text-amber-600 dark:text-amber-400"
    >
      <kbd className="font-semibold">{promoteShortcutLabel}</kbd>
      {positionNumber !== undefined ? `#${positionNumber} ` : null}
      {t('agent.pendingQueue.nextToRun', 'next to run')}
    </span>
  );

  const handleCancel = async (messageId: string) => {
    if (disabled || cancellingId || tierUpdatingId) {
      return;
    }
    setCancellingId(messageId);
    try {
      await onCancel(messageId);
    } catch (err) {
      // #3565: cancelPendingPrompt rethrows after recording the error, and the
      // button fires this handler with `void` — without a catch here the
      // rejection was lost and the card simply did nothing. Say so locally.
      logger.error('Failed to cancel queued prompt:', err);
      toast.error(t('agent.pendingQueue.cancelFailed'));
    } finally {
      setCancellingId(null);
    }
  };

  const handleSetTier = async (messageId: string, tier: PendingQueueTier) => {
    if (disabled || cancellingId || tierUpdatingId || !onSetTier) {
      return;
    }
    setTierUpdatingId(messageId);
    try {
      await onSetTier(messageId, tier);
    } catch (err) {
      // The backend re-emits PendingQueueUpdated on success, so state
      // refreshes itself; a failure only needs a local toast.
      logger.error('Failed to update waiting tier:', err);
      toast.error(t('agent.pendingQueue.tierUpdateFailed'));
    } finally {
      setTierUpdatingId(null);
    }
  };

  const anyInFlight = !!cancellingId || !!tierUpdatingId;

  return (
    <div
      className="relative mb-2 px-1"
      onMouseEnter={() => setExpanded(true)}
      onMouseLeave={() => setExpanded(false)}
      onFocusCapture={() => setExpanded(true)}
      onBlurCapture={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
          setExpanded(false);
        }
      }}
    >
      <div
        className={cn(
          'relative transition-[min-height] duration-200 ease-out motion-reduce:transition-none',
          expanded ? 'min-h-[auto]' : 'min-h-[2.75rem]',
        )}
        style={
          expanded
            ? undefined
            : {
                minHeight: `${Math.min(44 + (visibleItems.length - 1) * 8, 72)}px`,
              }
        }
        role="status"
        aria-live="polite"
        aria-label={t('agent.pendingQueue.label', 'Queued prompts')}
      >
        {visibleItems.map((item, index) => {
          const depth = index;
          const isFront = depth === 0;
          const message = item.message;
          const tier = item.tier;
          const isImmediate = tier === 'immediate';
          const isCancelling = cancellingId === message.id;
          const isTierUpdating = tierUpdatingId === message.id;
          const preview = previewText(message, t);

          return (
            <div
              key={message.id}
              data-pending-card=""
              data-tier={tier}
              data-front={isFront ? 'true' : 'false'}
              className={cn(
                'w-full rounded-xl border border-border/50 bg-background/80 px-3 py-2 shadow-sm backdrop-blur-md supports-[backdrop-filter]:bg-background/55 transition-all duration-200 ease-out motion-reduce:transition-none',
                // The front card stays in normal flow in both states so the
                // container height follows that card. Hover then cannot move
                // the front card out from under the pointer.
                isFront || expanded ? 'relative' : 'absolute inset-x-0',
                // Collapsed: only the front card receives pointer events so tap
                // expands / cancels on touch devices without hover.
                !expanded && !isFront && 'pointer-events-none',
                expanded && 'pointer-events-auto mb-1.5 last:mb-0',
              )}
              style={
                expanded || isFront
                  ? {
                      opacity: 1,
                      transform: 'none',
                      zIndex: visibleItems.length - depth,
                    }
                  : {
                      top: `${depth * 6}px`,
                      opacity: Math.max(0.45, 1 - depth * 0.18),
                      transform: `scale(${1 - depth * 0.03})`,
                      zIndex: visibleItems.length - depth,
                    }
              }
              onClick={() => {
                if (!expanded) {
                  setExpanded(true);
                }
              }}
            >
              <div className="flex items-start gap-2">
                <div className="min-w-0 flex-1">
                  <div className="mb-0.5 flex items-center gap-2 text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
                    <span
                      className="inline-flex items-center gap-1"
                      data-testid="pending-tier-badge"
                    >
                      {isImmediate ? (
                        <Zap className="h-3 w-3" aria-hidden="true" />
                      ) : (
                        <Clock className="h-3 w-3" aria-hidden="true" />
                      )}
                      {isImmediate
                        ? t('agent.pendingQueue.tierImmediate', 'Next turn')
                        : t('agent.pendingQueue.tierIdle', 'When idle')}
                    </span>
                    <span className="text-muted-foreground/70">
                      #{index + 1}
                    </span>
                    {/* #3862: single-instance chip. On the target card when
                      expanded (or when the target is the collapsed front
                      card); otherwise, while collapsed with the target
                      hidden at depth >= 1, the front card carries the
                      fallback form instead. */}
                    {onSetTier && index === targetIndex && (expanded || isFront)
                      ? renderPromoteChip()
                      : null}
                    {onSetTier && !expanded && isFront && targetIndex >= 1
                      ? renderPromoteChip(
                          targetIndex < visibleItems.length
                            ? targetIndex + 1
                            : undefined,
                        )
                      : null}
                  </div>
                  <p
                    className="truncate text-sm text-foreground/90"
                    title={preview}
                  >
                    {preview}
                  </p>
                </div>
                {onSetTier ? (
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon"
                    className={cn(
                      'h-7 w-7 shrink-0 text-muted-foreground hover:text-foreground',
                      !expanded && !isFront && 'opacity-0',
                    )}
                    disabled={disabled || anyInFlight}
                    data-testid="pending-tier-button"
                    aria-label={
                      isImmediate
                        ? t(
                            'agent.pendingQueue.demoteNamed',
                            'Wait for idle: {{preview}}',
                            { preview },
                          )
                        : t(
                            'agent.pendingQueue.promoteNamed',
                            'Run next: {{preview}}',
                            { preview },
                          )
                    }
                    title={
                      isImmediate
                        ? t('agent.pendingQueue.demote', 'Wait for idle')
                        : t('agent.pendingQueue.promote', 'Run next')
                    }
                    onClick={(event) => {
                      event.stopPropagation();
                      void handleSetTier(
                        message.id,
                        isImmediate ? 'idle' : 'immediate',
                      );
                    }}
                  >
                    {isTierUpdating ? (
                      <Loader2 className="h-3.5 w-3.5 animate-spin" />
                    ) : isImmediate ? (
                      <Undo2 className="h-3.5 w-3.5" />
                    ) : (
                      <Zap className="h-3.5 w-3.5" />
                    )}
                  </Button>
                ) : null}
                <Button
                  type="button"
                  variant="ghost"
                  size="icon"
                  className={cn(
                    'h-7 w-7 shrink-0 text-muted-foreground hover:text-destructive',
                    !expanded && !isFront && 'opacity-0',
                  )}
                  disabled={disabled || anyInFlight}
                  aria-label={t(
                    'agent.pendingQueue.cancelNamed',
                    'Cancel queued prompt: {{preview}}',
                    { preview },
                  )}
                  onClick={(event) => {
                    event.stopPropagation();
                    void handleCancel(message.id);
                  }}
                >
                  {isCancelling ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <X className="h-3.5 w-3.5" />
                  )}
                </Button>
              </div>
            </div>
          );
        })}
      </div>
      {items.length > visibleItems.length ? (
        <p className="mt-1 text-center text-[10px] text-muted-foreground">
          {t('agent.pendingQueue.more', '+{{count}} more', {
            count: items.length - visibleItems.length,
          })}
        </p>
      ) : null}
    </div>
  );
}
