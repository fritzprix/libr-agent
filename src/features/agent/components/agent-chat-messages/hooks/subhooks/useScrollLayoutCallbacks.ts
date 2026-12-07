import { useCallback, type MutableRefObject } from 'react';
import type { BottomAlignmentPhase } from '../../types';
import { isBottomAlignmentActive } from '../../utils';

export interface UseScrollLayoutCallbacksOptions {
  groupedMessageCountRef: MutableRefObject<number>;
  prependCount: number;
  virtuosoAtBottomRef: MutableRefObject<boolean>;
  isPreservingPrependPositionRef: MutableRefObject<boolean>;
  /** >0 while the user is mid upward-read but before follow is fully paused. */
  upwardReleaseDistanceRef: MutableRefObject<number>;
  visualBottomRef: MutableRefObject<boolean>;
  shouldFollowLatestRef: MutableRefObject<boolean>;
  bottomAlignmentPhaseRef: MutableRefObject<BottomAlignmentPhase>;
  markBottomAlignmentLayoutChanged: (reason: string) => void;
  scheduleBottomAlignmentVerification: (
    reason: string,
    visualBottom: boolean,
    virtuosoAtBottom: boolean,
  ) => void;
  scheduleScrollToBottom: (reason: string, virtuosoAtBottom?: boolean) => void;
  logScrollState: (
    event: string,
    extra?: Record<string, boolean | number | string | undefined>,
  ) => void;
}

/**
 * Layout-change callbacks handed to Virtuoso and the ResizeObservers:
 * keep the bottom alignment / follow decisions in one place so the DOM
 * listener subhook stays about raw scroll events only.
 */
export function useScrollLayoutCallbacks({
  groupedMessageCountRef,
  prependCount,
  virtuosoAtBottomRef,
  isPreservingPrependPositionRef,
  upwardReleaseDistanceRef,
  visualBottomRef,
  shouldFollowLatestRef,
  bottomAlignmentPhaseRef,
  markBottomAlignmentLayoutChanged,
  scheduleBottomAlignmentVerification,
  scheduleScrollToBottom,
  logScrollState,
}: UseScrollLayoutCallbacksOptions) {
  const handleResizeObserverLayoutChange = useCallback(
    (reason: 'content-resize-observer' | 'scroller-resize-observer') => {
      if (prependCount > 0 || isPreservingPrependPositionRef.current) {
        return;
      }

      // Mid upward-read: height changes must not force-follow the stream.
      if (upwardReleaseDistanceRef.current > 0 && !visualBottomRef.current) {
        markBottomAlignmentLayoutChanged(reason);
        return;
      }

      markBottomAlignmentLayoutChanged(reason);
      scheduleBottomAlignmentVerification(
        reason,
        visualBottomRef.current,
        virtuosoAtBottomRef.current,
      );
      if (
        !shouldFollowLatestRef.current &&
        !visualBottomRef.current &&
        !isBottomAlignmentActive(bottomAlignmentPhaseRef.current)
      ) {
        return;
      }

      scheduleScrollToBottom(reason, virtuosoAtBottomRef.current);
    },
    [
      isPreservingPrependPositionRef,
      markBottomAlignmentLayoutChanged,
      bottomAlignmentPhaseRef,
      prependCount,
      scheduleBottomAlignmentVerification,
      scheduleScrollToBottom,
      shouldFollowLatestRef,
      upwardReleaseDistanceRef,
      visualBottomRef,
    ],
  );

  const handleVirtuosoAtBottomStateChange = useCallback(
    (atBottom: boolean) => {
      virtuosoAtBottomRef.current = atBottom;
      logScrollState('virtuoso:atBottomStateChange', {
        atBottom,
      });
      if (atBottom) {
        scheduleBottomAlignmentVerification(
          'at-bottom-state-change',
          visualBottomRef.current,
          atBottom,
        );
      }
    },
    [logScrollState, scheduleBottomAlignmentVerification, visualBottomRef],
  );

  const handleTotalListHeightChanged = useCallback(
    (height: number) => {
      logScrollState('virtuoso:totalListHeightChanged', {
        height,
      });
      if (groupedMessageCountRef.current === 0) {
        logScrollState('virtuoso:totalListHeightChanged:skip', {
          height,
        });
        return;
      }

      if (prependCount > 0 || isPreservingPrependPositionRef.current) {
        logScrollState('virtuoso:totalListHeightChanged:prepend-skip', {
          height,
          prependCount,
        });
        return;
      }

      if (upwardReleaseDistanceRef.current > 0 && !visualBottomRef.current) {
        markBottomAlignmentLayoutChanged('total-list-height-changed');
        logScrollState('virtuoso:totalListHeightChanged:upward-skip', {
          height,
          upwardReleaseDistance: upwardReleaseDistanceRef.current,
        });
        return;
      }

      markBottomAlignmentLayoutChanged('total-list-height-changed');
      scheduleBottomAlignmentVerification(
        'total-list-height-changed',
        visualBottomRef.current,
        virtuosoAtBottomRef.current,
      );

      if (
        !isBottomAlignmentActive(bottomAlignmentPhaseRef.current) &&
        !shouldFollowLatestRef.current
      ) {
        logScrollState('virtuoso:totalListHeightChanged:skip', {
          height,
        });
        return;
      }

      scheduleScrollToBottom(
        'total-list-height-changed',
        virtuosoAtBottomRef.current,
      );
    },
    [
      bottomAlignmentPhaseRef,
      isPreservingPrependPositionRef,
      logScrollState,
      markBottomAlignmentLayoutChanged,
      prependCount,
      scheduleBottomAlignmentVerification,
      scheduleScrollToBottom,
      shouldFollowLatestRef,
      upwardReleaseDistanceRef,
      visualBottomRef,
    ],
  );

  return {
    handleResizeObserverLayoutChange,
    handleVirtuosoAtBottomStateChange,
    handleTotalListHeightChanged,
  };
}
