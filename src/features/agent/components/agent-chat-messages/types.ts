import { type MutableRefObject } from 'react';
import type { Message } from '@/models/chat';
import type { useAgentChat } from '@/context/AgentChatContext';
import type { useAgentSession } from '@/context/AgentSessionContext';
import type { MessageLayoutStyle } from '@/lib/services/settings-service';

export const INITIAL_FIRST_ITEM_INDEX = 10_000;
export const CHAT_COMPOSER_CLEARANCE = 24;
export const SCROLL_TO_LATEST_BUTTON_OFFSET = CHAT_COMPOSER_CLEARANCE + 16;
// Visual bottom tolerates ~one line of noise: at 4px, sub-pixel rounding and
// browser zoom made the FAB flap between hidden/shown while visually pinned.
// 16px still reads as "at the bottom" to the eye.
export const VISUAL_BOTTOM_THRESHOLD = 16;
// Treat three explicit upward scroll gestures as "the user is reading history,
// stop force-following the latest stream". The test harness uses ~12px per
// gesture, so 36px is the practical threshold here.
export const BOTTOM_FOLLOW_RELEASE_SCROLL_DISTANCE = 36;
// When the scroller is at the true top (no older-message header, first bubble
// at scrollTop≈0), treat that as explicit history reading even if the upward
// release distance has not yet hit BOTTOM_FOLLOW_RELEASE_SCROLL_DISTANCE.
// Short Non-Thinking sessions often reach the top in one gesture.
export const NEAR_TOP_SCROLL_THRESHOLD = 8;
// Fixed Virtuoso Header height so switching between empty / load-older /
// loading-older pills cannot reflow the first bubble (mid-prepend nudge).
export const CHAT_LIST_HEADER_MIN_HEIGHT_PX = 28;
// Ignore scroll events caused by our own bottom-forcing scroll for one short
// window so programmatic movement does not look like user intent.
export const SELF_SCROLL_IGNORE_WINDOW_MS = 160;
// Streaming reflow can emit negative scrollDelta without a user gesture.
// Only treat upward movement as follow-release intent while a recent wheel,
// touchmove, or upward-key event is inside this window.
export const USER_SCROLL_INTENT_WINDOW_MS = 250;
// Keyboard keys that move the scroller upward, matching the wheel-up and
// touch-drag intent marks.
export const UPWARD_NAVIGATION_KEYS = new Set(['ArrowUp', 'PageUp', 'Home']);

export type BottomAlignmentPhase =
  | 'idle'
  | 'requesting'
  | 'verifying'
  | 'aligned'
  | 'aborted';

export interface AgentChatVirtuosoContext {
  agentError: ReturnType<typeof useAgentChat>['error'];
  agentLlmError: ReturnType<typeof useAgentChat>['llmError'];
  /** #3397: true when the model changed while an error was showing. */
  retryAfterModelChange: ReturnType<
    typeof useAgentChat
  >['retryAfterModelChange'];
  /** #3397: opens the model picker from an error bubble. */
  requestOpenModelPicker: ReturnType<
    typeof useAgentChat
  >['requestOpenModelPicker'];
  footerEndRef: MutableRefObject<HTMLDivElement | null>;
  hasOlderMessages: boolean;
  isLoadingOlderMessages: boolean;
  latestMessage: Message | undefined;
  loadingOlderLabel: string;
  /** Manual recovery when Virtuoso startReached was already consumed. */
  onLoadOlderMessages: () => void;
  pendingApprovals: ReturnType<typeof useAgentSession>['pendingApprovals'];
  respondToToolApproval: ReturnType<
    typeof useAgentSession
  >['respondToToolApproval'];
  retryMessage: ReturnType<typeof useAgentChat>['retryMessage'];
  scrollToLoadOlderLabel: string;
  sessionAssistantName: string;
  workflowStatus: ReturnType<typeof useAgentChat>['workflowStatus'];
  executionMode: ReturnType<typeof useAgentSession>['executionMode'];
  messageLayout: MessageLayoutStyle;
}

export type AgentChatVirtuosoContextProps = {
  context: AgentChatVirtuosoContext;
};
