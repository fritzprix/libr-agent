import { applyViewedAtToSession } from '@/lib/session-utils';
import { setWaitingForSlot } from '@/lib/waiting-slot';
import type { AgentSession } from '@/models/agent';
import type {
  PendingApprovalKind,
  WorkflowCompletionReason,
  SessionRuntimeState,
} from '@/models/agent-ipc';

export interface AgentEventPayload {
  type: string;
  sessionId?: string;
  status?: AgentSession['status'];
  statusReason?: string | null;
  message?: {
    role: 'user' | 'assistant' | 'system' | 'tool';
    createdAt: number;
  };
  toolCallId?: string;
  approvalKind?: PendingApprovalKind;
  approved?: boolean;
  reason?: WorkflowCompletionReason;
  runtimeState?: SessionRuntimeState;
  /** Waiting-for-active-slot display flag (#3435). */
  waitingForSlot?: boolean;
}

interface EventLogger {
  error: (message: string, ...args: unknown[]) => unknown;
}

interface EventHandlerDeps {
  activeSessionId?: string;
  applySessionUpdate: (
    sessionId: string,
    updater: (session: AgentSession) => AgentSession,
  ) => void;
  clearPendingApproval: (sessionId: string, toolCallId: string) => void;
  logger: EventLogger;
  markSessionViewed: (sessionId: string, viewedAt?: Date) => Promise<void>;
  pendingApprovalKeysRef: { current: Set<string> };
}

type AgentEventHandler = (
  payload: AgentEventPayload,
  deps: EventHandlerDeps,
) => void;

function applyViewedAttentionUpdate(args: {
  activeSessionId?: string;
  applySessionUpdate: EventHandlerDeps['applySessionUpdate'];
  attentionAt: Date;
  logger: EventLogger;
  markSessionViewed: EventHandlerDeps['markSessionViewed'];
  onSessionUpdate: (session: AgentSession) => AgentSession;
  sessionId: string;
  viewedErrorMessage: string;
}) {
  const {
    activeSessionId,
    applySessionUpdate,
    attentionAt,
    logger,
    markSessionViewed,
    onSessionUpdate,
    sessionId,
    viewedErrorMessage,
  } = args;
  const shouldMarkViewed = sessionId === activeSessionId;

  applySessionUpdate(sessionId, (session) => {
    const nextSession = onSessionUpdate(session);
    return shouldMarkViewed
      ? applyViewedAtToSession(nextSession, attentionAt)
      : nextSession;
  });

  if (shouldMarkViewed) {
    void markSessionViewed(sessionId, attentionAt).catch((error) => {
      logger.error(viewedErrorMessage, error);
    });
  }
}

const handleStatusChanged: AgentEventHandler = (payload, deps) => {
  const nextStatus = payload.status;
  if (!payload.sessionId || nextStatus === undefined) {
    return;
  }

  deps.applySessionUpdate(payload.sessionId, (session) => ({
    ...session,
    status: nextStatus,
    statusReason: payload.statusReason ?? undefined,
    provisioningStep:
      nextStatus === 'provisioning' ? session.provisioningStep : undefined,
  }));
};

const handleMessageAdded: AgentEventHandler = (payload, deps) => {
  if (!payload.sessionId || !payload.message) {
    return;
  }

  const messageAt = new Date(payload.message.createdAt);
  const shouldMarkViewed = payload.sessionId === deps.activeSessionId;

  deps.applySessionUpdate(payload.sessionId, (session) => ({
    ...session,
    lastMessageAt: messageAt,
    lastViewedAt: shouldMarkViewed ? messageAt : session.lastViewedAt,
  }));
};

const handleWorkflowCompleted: AgentEventHandler = (payload, deps) => {
  if (!payload.sessionId || payload.reason !== 'recurringStop') {
    return;
  }

  const attentionAt = new Date();
  applyViewedAttentionUpdate({
    activeSessionId: deps.activeSessionId,
    applySessionUpdate: deps.applySessionUpdate,
    attentionAt,
    logger: deps.logger,
    markSessionViewed: deps.markSessionViewed,
    onSessionUpdate: (session) => ({
      ...session,
      lastAttentionAt: attentionAt,
      lastAttentionReason: 'recurringStop',
    }),
    sessionId: payload.sessionId,
    viewedErrorMessage:
      'Failed to mark active session viewed after recurring stop',
  });
};

const handleToolExecutionRequiresApproval: AgentEventHandler = (
  payload,
  deps,
) => {
  if (!payload.sessionId || !payload.toolCallId) {
    return;
  }

  const pendingApprovalKey = `${payload.sessionId}:${payload.toolCallId}`;
  if (deps.pendingApprovalKeysRef.current.has(pendingApprovalKey)) {
    return;
  }

  deps.pendingApprovalKeysRef.current.add(pendingApprovalKey);
  const attentionAt = new Date();
  applyViewedAttentionUpdate({
    activeSessionId: deps.activeSessionId,
    applySessionUpdate: deps.applySessionUpdate,
    attentionAt,
    logger: deps.logger,
    markSessionViewed: deps.markSessionViewed,
    onSessionUpdate: (session) => ({
      ...session,
      lastAttentionAt: attentionAt,
      lastAttentionReason: 'pendingApproval',
      pendingApprovalCount: (session.pendingApprovalCount ?? 0) + 1,
    }),
    sessionId: payload.sessionId,
    viewedErrorMessage:
      'Failed to mark active session viewed after approval request',
  });
};

const handleToolExecutionApprovalResolved: AgentEventHandler = (
  payload,
  deps,
) => {
  if (!payload.sessionId || !payload.toolCallId) {
    return;
  }

  deps.clearPendingApproval(payload.sessionId, payload.toolCallId);
};

const handleSessionRuntimeStateUpdated: AgentEventHandler = (payload, deps) => {
  if (!payload.sessionId || !payload.runtimeState) {
    return;
  }

  const dockerStep =
    payload.runtimeState.initialization.docker?.step ??
    payload.runtimeState.initialization.currentStep;
  const isProvisioning =
    payload.runtimeState.phase === 'initializing' &&
    payload.runtimeState.initialization.docker !== undefined;
  const isFailed = payload.runtimeState.phase === 'failed';

  deps.applySessionUpdate(payload.sessionId, (session) => {
    if (isProvisioning) {
      return {
        ...session,
        status: 'provisioning',
        provisioningStep: dockerStep,
      };
    }

    if (isFailed) {
      return {
        ...session,
        status: 'error',
        provisioningStep: undefined,
      };
    }

    return {
      ...session,
      provisioningStep: undefined,
    };
  });
};

/**
 * #3435: the backend guard started or ended waiting for an active
 * concurrency slot. Mirror the flag into the shared waiting-slot registry;
 * the stored session status is untouched (it stays `busy`).
 */
const handleWaitingForSlot: AgentEventHandler = (payload) => {
  if (!payload.sessionId || payload.waitingForSlot === undefined) {
    return;
  }
  setWaitingForSlot(payload.sessionId, payload.waitingForSlot);
};

const EVENT_HANDLERS: Record<string, AgentEventHandler> = {
  statusChanged: handleStatusChanged,
  messageAdded: handleMessageAdded,
  workflowCompleted: handleWorkflowCompleted,
  toolExecutionRequiresApproval: handleToolExecutionRequiresApproval,
  toolExecutionApprovalResolved: handleToolExecutionApprovalResolved,
  sessionRuntimeStateUpdated: handleSessionRuntimeStateUpdated,
  waitingForSlot: handleWaitingForSlot,
};

export function handleAgentEvent(
  payload: AgentEventPayload,
  deps: EventHandlerDeps,
) {
  const handler = EVENT_HANDLERS[payload.type];
  if (!handler) {
    return;
  }

  handler(payload, deps);
}
