import { useEffect, type MutableRefObject } from 'react';
import {
  BOTTOM_FOLLOW_RELEASE_SCROLL_DISTANCE,
  NEAR_TOP_SCROLL_THRESHOLD,
  UPWARD_NAVIGATION_KEYS,
  USER_SCROLL_INTENT_WINDOW_MS,
} from '../../types';
import { getScrollContentElement, isTrustedVisualBottom } from '../../utils';

export interface UseScrollDomListenersOptions {
  scrollerElement: HTMLDivElement | null;
  bottomThreshold: number;
  previousScrollTopRef: MutableRefObject<number | null>;
  scrollTopRef: MutableRefObject<number>;
  wasNearTopRef: MutableRefObject<boolean>;
  /** Set by wheel/touch/keyboard/scrollbar input; upward release ignores programmatic scrolls. */
  userScrollIntentUntilRef: MutableRefObject<number>;
  isStreamingContentGrowthRef: MutableRefObject<boolean>;
  selfScrollIgnoreUntilRef: MutableRefObject<number>;
  upwardReleaseDistanceRef: MutableRefObject<number>;
  visualBottomRef: MutableRefObject<boolean>;
  shouldFollowLatestRef: MutableRefObject<boolean>;
  isHistoryBrowsingRef: MutableRefObject<boolean>;
  isPreservingPrependPositionRef: MutableRefObject<boolean>;
  virtuosoAtBottomRef: MutableRefObject<boolean>;
  requestOlderMessages: (
    reason: 'start-reached' | 'dom-near-top' | 'manual-load-older',
  ) => void;
  enterHistoryBrowsing: (reason: string) => void;
  exitHistoryBrowsing: (reason: string) => void;
  resumeBottomFollow: (reason: string) => void;
  pauseBottomFollow: (reason: string) => void;
  abortBottomAlignment: (reason: string) => void;
  clearScheduledAutoScroll: () => void;
  scheduleBottomAlignmentVerification: (
    reason: string,
    visualBottom: boolean,
    virtuosoAtBottom: boolean,
  ) => void;
  setEffectivePinnedState: (nextPinned: boolean) => void;
  logScrollState: (
    event: string,
    extra?: Record<string, boolean | number | string | undefined>,
  ) => void;
  handleResizeObserverLayoutChange: (
    reason: 'content-resize-observer' | 'scroller-resize-observer',
  ) => void;
}

/**
 * Raw DOM scroll input for the scroller: `scroll` / `wheel` / `touchmove`
 * listeners driving the pinned / upward-release / near-top state machine,
 * plus the content and scroller ResizeObserver effects.
 */
export function useScrollDomListeners({
  scrollerElement,
  bottomThreshold,
  previousScrollTopRef,
  scrollTopRef,
  wasNearTopRef,
  userScrollIntentUntilRef,
  isStreamingContentGrowthRef,
  selfScrollIgnoreUntilRef,
  upwardReleaseDistanceRef,
  visualBottomRef,
  shouldFollowLatestRef,
  isHistoryBrowsingRef,
  isPreservingPrependPositionRef,
  virtuosoAtBottomRef,
  requestOlderMessages,
  enterHistoryBrowsing,
  exitHistoryBrowsing,
  resumeBottomFollow,
  pauseBottomFollow,
  abortBottomAlignment,
  clearScheduledAutoScroll,
  scheduleBottomAlignmentVerification,
  setEffectivePinnedState,
  logScrollState,
  handleResizeObserverLayoutChange,
}: UseScrollDomListenersOptions) {
  // DOM scroll listener
  useEffect(() => {
    if (!scrollerElement) {
      return;
    }

    const updatePinnedState = () => {
      const currentScrollTop = scrollerElement.scrollTop;
      const previousScrollTop = previousScrollTopRef.current;
      const scrollDelta =
        previousScrollTop === null ? 0 : currentScrollTop - previousScrollTop;
      previousScrollTopRef.current = currentScrollTop;
      scrollTopRef.current = currentScrollTop;
      const distanceFromBottom =
        scrollerElement.scrollHeight -
        currentScrollTop -
        scrollerElement.clientHeight;
      const isSelfScroll = performance.now() < selfScrollIgnoreUntilRef.current;

      // Prepend/older-page layout can briefly report distanceFromBottom≈0 while
      // scrollTop is still at the top. Never treat that as "reached bottom".
      const trustedVisualBottom = isTrustedVisualBottom(
        distanceFromBottom,
        currentScrollTop,
        {
          threshold: bottomThreshold,
          scrollHeight: scrollerElement.scrollHeight,
          clientHeight: scrollerElement.clientHeight,
        },
      );
      visualBottomRef.current = trustedVisualBottom;

      if (trustedVisualBottom) {
        upwardReleaseDistanceRef.current = 0;
        // Leave history browsing only when the user is actually at the latest
        // end — not when top-edge / collapsed-height falsely reports bottom.
        if (isHistoryBrowsingRef.current) {
          if (currentScrollTop > NEAR_TOP_SCROLL_THRESHOLD) {
            exitHistoryBrowsing('bottom-reached');
            resumeBottomFollow('bottom-reached');
          }
        } else {
          resumeBottomFollow('bottom-reached');
        }
      } else {
        if (scrollDelta > 0) {
          upwardReleaseDistanceRef.current = 0;
        } else if (
          !isPreservingPrependPositionRef.current &&
          scrollDelta < 0 &&
          !isSelfScroll &&
          (!isStreamingContentGrowthRef.current ||
            performance.now() < userScrollIntentUntilRef.current)
        ) {
          upwardReleaseDistanceRef.current += Math.abs(scrollDelta);
          if (
            shouldFollowLatestRef.current &&
            upwardReleaseDistanceRef.current >=
              BOTTOM_FOLLOW_RELEASE_SCROLL_DISTANCE
          ) {
            abortBottomAlignment('explicit-scroll-up');
            clearScheduledAutoScroll();
            pauseBottomFollow('explicit-scroll-up');
          }
        }

        if (
          shouldFollowLatestRef.current &&
          !isPreservingPrependPositionRef.current &&
          !isSelfScroll &&
          currentScrollTop <= NEAR_TOP_SCROLL_THRESHOLD
        ) {
          enterHistoryBrowsing('reached-top');
          abortBottomAlignment('reached-top');
          clearScheduledAutoScroll();
          pauseBottomFollow('reached-top');
        }
      }

      // Level-edge fallback: Virtuoso startReached is one-shot and can be
      // consumed before hasOlderMessages is known. Re-arm load when the user
      // (re-)enters the near-top band after leaving it. Skip the first sample
      // and trusted visual-bottom (short chats fit both top and bottom).
      const isNearTop = currentScrollTop <= NEAR_TOP_SCROLL_THRESHOLD;
      if (
        isNearTop &&
        !wasNearTopRef.current &&
        previousScrollTop !== null &&
        !isSelfScroll &&
        !trustedVisualBottom
      ) {
        requestOlderMessages('dom-near-top');
      }
      wasNearTopRef.current = isNearTop;

      if (!trustedVisualBottom && !shouldFollowLatestRef.current) {
        virtuosoAtBottomRef.current = false;
        abortBottomAlignment('visual-bottom-lost');
        clearScheduledAutoScroll();
      }

      scheduleBottomAlignmentVerification(
        'scroll:updatePinnedState',
        trustedVisualBottom,
        virtuosoAtBottomRef.current,
      );

      setEffectivePinnedState(
        trustedVisualBottom || shouldFollowLatestRef.current,
      );
      logScrollState('scroll:updatePinnedState', {
        currentScrollTop,
        scrollDelta,
        distanceFromBottom,
        trustedVisualBottom,
        isSelfScroll,
        upwardReleaseDistance: upwardReleaseDistanceRef.current,
      });
    };

    const markUserScrollIntent = () => {
      userScrollIntentUntilRef.current =
        performance.now() + USER_SCROLL_INTENT_WINDOW_MS;
    };

    const handleScroll = () => {
      updatePinnedState();
    };

    const handleWheel = (event: WheelEvent) => {
      if (event.deltaY < 0) {
        markUserScrollIntent();
      }
    };

    const handleTouchMove = () => {
      markUserScrollIntent();
    };

    // Keyboard navigation moves the scroller without a wheel or touch event.
    const handleKeyDown = (event: KeyboardEvent) => {
      if (UPWARD_NAVIGATION_KEYS.has(event.key)) {
        markUserScrollIntent();
      }
    };

    // A press that lands on the scroller box itself (no child under the
    // pointer) is a scrollbar drag: it also scrolls without wheel or touch.
    const handlePointerDown = (event: PointerEvent) => {
      if (event.target === scrollerElement) {
        markUserScrollIntent();
      }
    };

    scrollerElement.addEventListener('scroll', handleScroll, { passive: true });
    scrollerElement.addEventListener('wheel', handleWheel, { passive: true });
    scrollerElement.addEventListener('touchmove', handleTouchMove, {
      passive: true,
    });
    scrollerElement.addEventListener('keydown', handleKeyDown);
    scrollerElement.addEventListener('pointerdown', handlePointerDown, {
      passive: true,
    });
    updatePinnedState();

    return () => {
      scrollerElement.removeEventListener('scroll', handleScroll);
      scrollerElement.removeEventListener('wheel', handleWheel);
      scrollerElement.removeEventListener('touchmove', handleTouchMove);
      scrollerElement.removeEventListener('keydown', handleKeyDown);
      scrollerElement.removeEventListener('pointerdown', handlePointerDown);
    };
  }, [
    abortBottomAlignment,
    bottomThreshold,
    clearScheduledAutoScroll,
    enterHistoryBrowsing,
    exitHistoryBrowsing,
    isHistoryBrowsingRef,
    isPreservingPrependPositionRef,
    logScrollState,
    pauseBottomFollow,
    requestOlderMessages,
    resumeBottomFollow,
    scheduleBottomAlignmentVerification,
    scrollerElement,
    selfScrollIgnoreUntilRef,
    setEffectivePinnedState,
    shouldFollowLatestRef,
    upwardReleaseDistanceRef,
    visualBottomRef,
  ]);

  // Content ResizeObserver
  useEffect(() => {
    const content = getScrollContentElement(scrollerElement);

    if (!content || typeof ResizeObserver === 'undefined') {
      return;
    }

    const observer = new ResizeObserver(() => {
      handleResizeObserverLayoutChange('content-resize-observer');
    });

    observer.observe(content);

    return () => {
      observer.disconnect();
    };
  }, [handleResizeObserverLayoutChange, scrollerElement]);

  // Scroller ResizeObserver
  useEffect(() => {
    if (!scrollerElement || typeof ResizeObserver === 'undefined') {
      return;
    }

    const observer = new ResizeObserver(() => {
      handleResizeObserverLayoutChange('scroller-resize-observer');
    });

    observer.observe(scrollerElement);

    return () => {
      observer.disconnect();
    };
  }, [handleResizeObserverLayoutChange, scrollerElement]);
}
