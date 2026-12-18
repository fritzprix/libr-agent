import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { VirtuosoHandle } from 'react-virtuoso';
import { getLogger } from '@/lib/logger';
import type { GroupedMessage } from '@/hooks/useMessageGrouping';
import type { Message } from '@/models/chat';
import type { useAgentChat } from '@/context/AgentChatContext';
import type { useAgentSession } from '@/context/AgentSessionContext';
import { INITIAL_FIRST_ITEM_INDEX, NEAR_TOP_SCROLL_THRESHOLD } from '../types';
import {
  getInitialTopMostItemIndex,
  getVisualBottomThreshold,
  isLayoutNeutralLatestMessageUpdate,
  isThinkingOnlyLatestMessageUpdate,
} from '../utils';

import { usePrependPreservation } from './subhooks/usePrependPreservation';
import { useBottomAlignment } from './subhooks/useBottomAlignment';
import { useScrollFollowState } from './subhooks/useScrollFollowState';
import { useScrollScheduler } from './subhooks/useScrollScheduler';
import { useHydrationTracking } from './subhooks/useHydrationTracking';
import { useOlderMessagesLoader } from './subhooks/useOlderMessagesLoader';
import { useScrollLayoutCallbacks } from './subhooks/useScrollLayoutCallbacks';
import { useScrollDomListeners } from './subhooks/useScrollDomListeners';

const logger = getLogger('AgentChatMessages');

export interface UseAgentChatScrollOptions {
  groupedMessages: GroupedMessage[];
  sessionId: string | undefined;
  latestMessage: Message | undefined;
  workflowStatus: ReturnType<typeof useAgentChat>['workflowStatus'];
  pendingApprovals: ReturnType<typeof useAgentSession>['pendingApprovals'];
  agentError: ReturnType<typeof useAgentChat>['error'];
  agentLlmError: ReturnType<typeof useAgentChat>['llmError'];
  /** True while an older-page fetch is in flight (header height may change). */
  isLoadingOlderMessages?: boolean;
  /** True when the session still has pages before the loaded window. */
  hasOlderMessages?: boolean;
  /** Fetch the previous page; errors are handled by the caller. */
  loadOlderMessages?: () => Promise<void>;
}

/**
 * Top-level chat-scroll composition. Owns the shared refs and the DOM /
 * session lifecycle effects' seams, and composes:
 *
 * - `useScrollFollowState` — pinned / follow / history-browsing state
 * - `usePrependPreservation` — firstItemIndex shifting on older-page prepends
 * - `useBottomAlignment` — bottom-alignment state machine
 * - `useScrollScheduler` — scheduled scroll-to-bottom
 * - `useHydrationTracking` — first-hydration bottom scroll
 * - `useOlderMessagesLoader` — older-page pagination + follow pause
 * - `useScrollLayoutCallbacks` — Virtuoso / ResizeObserver layout callbacks
 * - `useScrollDomListeners` — scroll/wheel/touchmove listeners + observers
 *
 * Effect order across the composition is significant (older-page pause →
 * session reset → unmount cleanup → DOM listeners/observers → reactive
 * auto-scroll); keep subhook call sites in that order.
 */
export function useAgentChatScroll({
  groupedMessages,
  sessionId,
  latestMessage,
  workflowStatus,
  pendingApprovals,
  agentError,
  agentLlmError,
  isLoadingOlderMessages = false,
  hasOlderMessages = false,
  loadOlderMessages,
}: UseAgentChatScrollOptions) {
  const footerEndRef = useRef<HTMLDivElement | null>(null);
  const virtuosoRef = useRef<VirtuosoHandle | null>(null);
  const virtuosoAtBottomRef = useRef(false);
  const previousScrollTopRef = useRef<number | null>(null);
  const scrollTopRef = useRef(0);
  const wasNearTopRef = useRef(false);
  const olderLoadInFlightRef = useRef(false);
  const groupedMessageCountRef = useRef(groupedMessages.length);
  const previousLatestMessageRef = useRef<Message | undefined>(latestMessage);
  const hasOlderMessagesRef = useRef(hasOlderMessages);
  const isLoadingOlderMessagesRef = useRef(isLoadingOlderMessages);
  const loadOlderMessagesRef = useRef(loadOlderMessages);
  const userScrollIntentUntilRef = useRef(0);
  const isStreamingContentGrowthRef = useRef(false);
  hasOlderMessagesRef.current = hasOlderMessages;
  isLoadingOlderMessagesRef.current = isLoadingOlderMessages;
  loadOlderMessagesRef.current = loadOlderMessages;
  isStreamingContentGrowthRef.current =
    workflowStatus === 'busy' ||
    workflowStatus === 'queued' ||
    latestMessage?.isStreaming === true;

  const [scrollerElement, setScrollerElement] = useState<HTMLDivElement | null>(
    null,
  );
  const scrollerElementRef = useRef<HTMLDivElement | null>(null);
  scrollerElementRef.current = scrollerElement;

  const bottomThreshold = getVisualBottomThreshold();

  const scrollDebugStateRef = useRef({
    sessionId: sessionId,
    firstItemIndex: INITIAL_FIRST_ITEM_INDEX,
    effectiveFirstItemIndex: INITIAL_FIRST_ITEM_INDEX,
  });

  // groupedMessages.length is listed as a dep so the computed value is never
  // stale across remount paths (session-keyed remounts, error-boundary
  // recovery): Virtuoso only consumes initialTopMostItemIndex at mount, so
  // recomputing it on length changes is inert for a live mount, while the
  // session-reset effect below self-heals the live position.
  const initialTopMostItemIndex = useMemo(() => {
    return getInitialTopMostItemIndex(
      INITIAL_FIRST_ITEM_INDEX,
      groupedMessages.length,
    );
  }, [sessionId, groupedMessages.length]);

  // Keep identity stable — logScrollState used to depend on scrollerElement and
  // cascaded into scheduleScrollToBottom / requestBottomAlignment, which
  // re-fired the session-reset effect (force bottom) on unrelated re-renders.
  const logScrollState = useCallback(
    (
      event: string,
      extra: Record<string, boolean | number | string | undefined> = {},
    ) => {
      if (!import.meta.env.DEV) {
        return;
      }

      const currentState = scrollDebugStateRef.current;
      logger.debug('[scroll-debug] AgentChatMessages', {
        event,
        sessionId: currentState.sessionId,
        groupedMessageCount: groupedMessageCountRef.current,
        firstItemIndex: currentState.firstItemIndex,
        effectiveFirstItemIndex: currentState.effectiveFirstItemIndex,
        isPinned: isPinnedToBottomRef.current,
        visualBottom: visualBottomRef.current,
        shouldFollowLatest: shouldFollowLatestRef.current,
        bottomAlignmentPhase: bottomAlignmentPhaseRef.current,
        hasVirtuosoHandle: !!virtuosoRef.current,
        hasScroller: !!scrollerElementRef.current,
        hasFooterSentinel: !!footerEndRef.current,
        ...extra,
      });
    },
    [],
  );

  // 1. Follow state management
  const {
    isPinned,
    isPinnedToBottomRef,
    visualBottomRef,
    shouldFollowLatestRef,
    upwardReleaseDistanceRef,
    selfScrollIgnoreUntilRef,
    isHistoryBrowsingRef,
    setEffectivePinnedState,
    enterHistoryBrowsing,
    exitHistoryBrowsing,
    resumeBottomFollow,
    pauseBottomFollow,
  } = useScrollFollowState({ logScrollState });

  // 2. Prepend preservation management
  const {
    firstItemIndex,
    effectiveFirstItemIndex,
    prependCount,
    isPreservingPrependPositionRef,
    prependStabilizeTimeoutRef,
  } = usePrependPreservation({
    groupedMessages,
    sessionId,
    logScrollState,
  });

  scrollDebugStateRef.current = {
    sessionId,
    firstItemIndex,
    effectiveFirstItemIndex,
  };

  groupedMessageCountRef.current = groupedMessages.length;

  // 3. Bottom alignment state machine
  const {
    bottomAlignmentPhaseRef,
    bottomAlignmentLayoutVersionRef,
    bottomAlignmentRequestedVersionRef,
    clearBottomAlignmentVerifyFrame,
    setBottomAlignmentPhase,
    requestBottomAlignment,
    abortBottomAlignment,
    markBottomAlignmentLayoutChanged,
    scheduleBottomAlignmentVerification,
  } = useBottomAlignment({
    isPreservingPrependPositionRef,
    logScrollState,
  });

  // 4. Scroll scheduler logic
  const { clearScheduledAutoScroll, scheduleScrollToBottom } =
    useScrollScheduler({
      virtuosoRef,
      footerEndRef,
      groupedMessageCountRef,
      selfScrollIgnoreUntilRef,
      shouldFollowLatestRef,
      isPreservingPrependPositionRef,
      isHistoryBrowsingRef,
      upwardReleaseDistanceRef,
      bottomAlignmentPhaseRef,
      bottomAlignmentLayoutVersionRef,
      bottomAlignmentRequestedVersionRef,
      visualBottomRef,
      scrollTopRef,
      setBottomAlignmentPhase,
      scheduleBottomAlignmentVerification,
      logScrollState,
    });

  // 5. Hydration tracking
  const { hasHydratedMessagesRef } = useHydrationTracking({
    sessionId,
    groupedMessagesLength: groupedMessages.length,
    isPinnedToBottomRef,
    isPreservingPrependPositionRef,
    prependStabilizeTimeoutRef,
    requestBottomAlignment,
    scheduleScrollToBottom,
    logScrollState,
  });

  // 6. Older-messages pagination (effect + triggers)
  const { requestOlderMessages, handleReachTop, handleManualLoadOlder } =
    useOlderMessagesLoader({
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
    });

  // 7. Virtuoso / ResizeObserver layout callbacks
  const {
    handleResizeObserverLayoutChange,
    handleVirtuosoAtBottomStateChange,
    handleTotalListHeightChanged,
  } = useScrollLayoutCallbacks({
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
  });

  // Session change only. Callbacks live in a ref so scroller attach / rerenders
  // cannot re-trigger force bottom (`session-changed` bypasses all suppressors).
  const sessionResetActionsRef = useRef({
    setBottomAlignmentPhase,
    clearBottomAlignmentVerifyFrame,
    setEffectivePinnedState,
    clearScheduledAutoScroll,
    logScrollState,
    requestBottomAlignment,
    scheduleScrollToBottom,
    exitHistoryBrowsing,
  });
  sessionResetActionsRef.current = {
    setBottomAlignmentPhase,
    clearBottomAlignmentVerifyFrame,
    setEffectivePinnedState,
    clearScheduledAutoScroll,
    logScrollState,
    requestBottomAlignment,
    scheduleScrollToBottom,
    exitHistoryBrowsing,
  };

  useEffect(() => {
    const {
      setBottomAlignmentPhase: setPhase,
      clearBottomAlignmentVerifyFrame: clearVerify,
      setEffectivePinnedState: setPinned,
      clearScheduledAutoScroll: clearAutoScroll,
      logScrollState: logState,
      requestBottomAlignment: requestAlignment,
      scheduleScrollToBottom: scheduleBottom,
      exitHistoryBrowsing: exitHistory,
    } = sessionResetActionsRef.current;

    setPhase('idle', 'session-reset');
    clearVerify();
    bottomAlignmentRequestedVersionRef.current =
      bottomAlignmentLayoutVersionRef.current;
    virtuosoAtBottomRef.current = false;
    visualBottomRef.current = true;
    shouldFollowLatestRef.current = true;
    isPreservingPrependPositionRef.current = false;
    upwardReleaseDistanceRef.current = 0;
    userScrollIntentUntilRef.current = 0;
    exitHistory('session-changed');
    setPinned(true);
    clearAutoScroll();
    if (prependStabilizeTimeoutRef.current !== null) {
      window.clearTimeout(prependStabilizeTimeoutRef.current);
      prependStabilizeTimeoutRef.current = null;
    }
    previousScrollTopRef.current = null;
    scrollTopRef.current = 0;
    wasNearTopRef.current = false;
    olderLoadInFlightRef.current = false;
    logState('sessionEffect:reset-bottom-alignment');
    requestAlignment('session-changed');
    scheduleBottom('session-changed', false);
  }, [sessionId]);

  // Unmount cleanup
  useEffect(() => {
    return () => {
      clearScheduledAutoScroll();
      if (prependStabilizeTimeoutRef.current !== null) {
        window.clearTimeout(prependStabilizeTimeoutRef.current);
        prependStabilizeTimeoutRef.current = null;
      }
      clearBottomAlignmentVerifyFrame();
    };
  }, [
    clearBottomAlignmentVerifyFrame,
    clearScheduledAutoScroll,
    prependStabilizeTimeoutRef,
  ]);

  // 8. DOM scroll/wheel/touch listeners + content/scroller ResizeObservers
  useScrollDomListeners({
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
  });

  const handleManualScrollToBottom = useCallback(() => {
    visualBottomRef.current = true;
    upwardReleaseDistanceRef.current = 0;
    exitHistoryBrowsing('manual-scroll-to-bottom');
    requestBottomAlignment('manual-scroll-to-bottom');
    resumeBottomFollow('manual-scroll-to-bottom');
    setEffectivePinnedState(true);
    logScrollState('scrollToBottom:manual');
    scheduleScrollToBottom(
      'manual-scroll-to-bottom',
      virtuosoAtBottomRef.current,
    );
  }, [
    exitHistoryBrowsing,
    logScrollState,
    requestBottomAlignment,
    resumeBottomFollow,
    scheduleScrollToBottom,
    setEffectivePinnedState,
    upwardReleaseDistanceRef,
    visualBottomRef,
  ]);

  // Reactive state change tracking
  useEffect(() => {
    const previousLatestMessage = previousLatestMessageRef.current;
    previousLatestMessageRef.current = latestMessage;

    if (
      groupedMessages.length > 0 &&
      hasHydratedMessagesRef.current.hasMessages &&
      visualBottomRef.current &&
      scrollTopRef.current > NEAR_TOP_SCROLL_THRESHOLD &&
      !isPreservingPrependPositionRef.current &&
      !isLoadingOlderMessages
    ) {
      if (isHistoryBrowsingRef.current) {
        exitHistoryBrowsing('bottom-context-restored');
      }
      resumeBottomFollow('bottom-context-restored');
    }

    if (
      prependCount > 0 ||
      isPreservingPrependPositionRef.current ||
      isLoadingOlderMessages ||
      isHistoryBrowsingRef.current
    ) {
      logScrollState('reactive-state-change:prepend-skip', {
        prependCount,
        messageId: latestMessage?.id,
      });
      return;
    }

    if (!shouldFollowLatestRef.current) {
      return;
    }

    if (
      isLayoutNeutralLatestMessageUpdate(previousLatestMessage, latestMessage)
    ) {
      logScrollState(
        isThinkingOnlyLatestMessageUpdate(previousLatestMessage, latestMessage)
          ? 'reactive-state-change:thinking-only-skip'
          : 'reactive-state-change:layout-neutral-skip',
        {
          messageId: latestMessage?.id,
        },
      );
      return;
    }

    scheduleScrollToBottom(
      'reactive-state-change',
      virtuosoAtBottomRef.current,
    );
  }, [
    latestMessage,
    workflowStatus,
    pendingApprovals?.length,
    agentError,
    agentLlmError,
    groupedMessages.length,
    hasHydratedMessagesRef,
    isHistoryBrowsingRef,
    isLoadingOlderMessages,
    isPreservingPrependPositionRef,
    logScrollState,
    prependCount,
    exitHistoryBrowsing,
    resumeBottomFollow,
    scheduleScrollToBottom,
    shouldFollowLatestRef,
    scrollTopRef,
    visualBottomRef,
  ]);

  return {
    virtuosoRef,
    footerEndRef,
    scrollerElement,
    setScrollerElement,
    effectiveFirstItemIndex,
    isPinned,
    handleVirtuosoAtBottomStateChange,
    handleTotalListHeightChanged,
    handleManualScrollToBottom,
    handleReachTop,
    handleManualLoadOlder,
    initialTopMostItemIndex,
    bottomThreshold,
    logScrollState,
  };
}
