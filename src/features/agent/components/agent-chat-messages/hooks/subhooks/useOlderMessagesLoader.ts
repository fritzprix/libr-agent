import { useCallback, useEffect, type MutableRefObject } from 'react';

export interface UseOlderMessagesLoaderOptions {
  /** True while an older-page fetch is in flight (header height may change). */
  isLoadingOlderMessages: boolean;
  hasOlderMessagesRef: MutableRefObject<boolean>;
  isLoadingOlderMessagesRef: MutableRefObject<boolean>;
  loadOlderMessagesRef: MutableRefObject<(() => Promise<void>) | undefined>;
  /** Guards against overlapping older-page fetches started from any trigger. */
  olderLoadInFlightRef: MutableRefObject<boolean>;
  visualBottomRef: MutableRefObject<boolean>;
  isPreservingPrependPositionRef: MutableRefObject<boolean>;
  enterHistoryBrowsing: (reason: string) => void;
  abortBottomAlignment: (reason: string) => void;
  clearScheduledAutoScroll: () => void;
  pauseBottomFollow: (reason: string) => void;
  setEffectivePinnedState: (nextPinned: boolean) => void;
  logScrollState: (
    event: string,
    extra?: Record<string, boolean | number | string | undefined>,
  ) => void;
}

/**
 * Older-messages pagination: pauses bottom follow while an older-page fetch
 * runs or is armed, and exposes the three triggers (Virtuoso startReached,
 * DOM near-top, manual "load older").
 */
export function useOlderMessagesLoader({
  isLoadingOlderMessages,
  hasOlderMessagesRef,
  isLoadingOlderMessagesRef,
  loadOlderMessagesRef,
  olderLoadInFlightRef,
  visualBottomRef,
  isPreservingPrependPositionRef,
  enterHistoryBrowsing,
  abortBottomAlignment,
  clearScheduledAutoScroll,
  pauseBottomFollow,
  setEffectivePinnedState,
  logScrollState,
}: UseOlderMessagesLoaderOptions) {
  // Older-page fetch changes header height before messages arrive. Pause follow
  // immediately so ResizeObserver / height churn cannot yank to bottom.
  useEffect(() => {
    if (!isLoadingOlderMessages) {
      return;
    }

    isPreservingPrependPositionRef.current = true;
    // Treat as away-from-bottom so resumeBottomFollow('bottom-context-restored')
    // cannot re-arm follow while older messages are loading.
    visualBottomRef.current = false;
    enterHistoryBrowsing('loading-older-messages');
    abortBottomAlignment('loading-older-messages');
    clearScheduledAutoScroll();
    pauseBottomFollow('loading-older-messages');
    setEffectivePinnedState(false);
    logScrollState('loading-older:armed');
  }, [
    abortBottomAlignment,
    clearScheduledAutoScroll,
    enterHistoryBrowsing,
    isLoadingOlderMessages,
    isPreservingPrependPositionRef,
    logScrollState,
    pauseBottomFollow,
    setEffectivePinnedState,
    visualBottomRef,
  ]);

  const requestOlderMessages = useCallback(
    (reason: 'start-reached' | 'dom-near-top' | 'manual-load-older') => {
      if (
        !hasOlderMessagesRef.current ||
        isLoadingOlderMessagesRef.current ||
        olderLoadInFlightRef.current ||
        !loadOlderMessagesRef.current
      ) {
        return;
      }

      // Pause follow only when an older-page load will actually run — a wasted
      // startReached on empty mount must not unpin / skip hydration scroll.
      olderLoadInFlightRef.current = true;
      visualBottomRef.current = false;
      enterHistoryBrowsing(reason);
      abortBottomAlignment(reason);
      clearScheduledAutoScroll();
      pauseBottomFollow(reason);
      setEffectivePinnedState(false);
      logScrollState(`${reason}:pause-follow`);

      void Promise.resolve(loadOlderMessagesRef.current())
        .catch(() => {
          // Swallowed: loadOlderMessages already handles and logs errors.
        })
        .finally(() => {
          olderLoadInFlightRef.current = false;
        });
    },
    [
      abortBottomAlignment,
      clearScheduledAutoScroll,
      enterHistoryBrowsing,
      logScrollState,
      pauseBottomFollow,
      setEffectivePinnedState,
      visualBottomRef,
    ],
  );

  const handleReachTop = useCallback(() => {
    requestOlderMessages('start-reached');
  }, [requestOlderMessages]);

  const handleManualLoadOlder = useCallback(() => {
    requestOlderMessages('manual-load-older');
  }, [requestOlderMessages]);

  return { requestOlderMessages, handleReachTop, handleManualLoadOlder };
}
