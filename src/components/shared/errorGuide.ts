import type { MessageError } from '@/models/chat';

/** Guide keys for the error bubble body and title (#3395). */
export type ErrorGuideKey =
  | 'authentication'
  | 'quota'
  | 'contextLimit'
  | 'requestRejected'
  | 'rateLimit'
  | 'network'
  | 'serverFault'
  | 'generic';

/** `red` = the user must fix something; `orange` = wait or a server fault. */
export type ErrorGuideTone = 'red' | 'orange';

/** Actions the UI may offer for an error (#3397). */
export type ErrorGuideAction = 'retry' | 'changeModel' | 'openSettings';

/**
 * Action list per guide key (#3397); the array order is the display order.
 * `retry` is included in the resolved result only when the error is
 * recoverable (see getErrorGuide).
 */
const GUIDE_ACTIONS: Record<ErrorGuideKey, ErrorGuideAction[]> = {
  authentication: ['openSettings'],
  quota: ['changeModel', 'openSettings'],
  contextLimit: ['changeModel', 'openSettings'],
  requestRejected: ['changeModel', 'openSettings'],
  rateLimit: ['retry'],
  network: ['retry'],
  serverFault: ['retry', 'changeModel'],
  generic: ['retry'],
};

export interface ErrorGuide {
  key: ErrorGuideKey;
  tone: ErrorGuideTone;
  /**
   * Actions to offer for this error (#3397). `retry` appears only when
   * `error.recoverable` is true; ErrorBubble may offer Retry as well after a
   * model change (the #3397 exception lives there).
   */
  actions: ErrorGuideAction[];
}

const GENERIC_GUIDE: { key: ErrorGuideKey; tone: ErrorGuideTone } = {
  key: 'generic',
  tone: 'red',
};

/** English fallback copy per guide key, used as `t()` defaultValue. */
export const ERROR_GUIDE_FALLBACKS: Record<
  ErrorGuideKey,
  { title: string; body: string }
> = {
  authentication: {
    title: 'API key problem',
    body: 'Your API key is missing or the service did not accept it. Open Settings, check the key for this assistant, and try again.',
  },
  quota: {
    title: 'Usage limit reached',
    body: 'The usage limit of this account is used up. Wait for the new period, raise the limit, or use another account, and try again.',
  },
  contextLimit: {
    title: 'Request too large',
    body: 'This request is larger than the context limit of the session. Remove some content, raise Max Input Context in Settings, and try again.',
  },
  requestRejected: {
    title: 'Request rejected',
    body: 'The service did not accept this request. Check the request and try again.',
  },
  rateLimit: {
    title: 'Too many requests',
    body: 'The service has too many requests right now. Wait a moment and try again. Waiting helps.',
  },
  network: {
    title: 'Connection problem',
    body: 'The connection to the service failed. Check your network and try again.',
  },
  serverFault: {
    title: 'Service problem',
    body: 'The AI service had a problem. This is not your fault. Wait a moment and try again.',
  },
  generic: {
    title: 'Error',
    body: 'The request failed and we do not know the reason yet. Open Details for the raw text, and try again.',
  },
};

/**
 * Resolve the error guide (key + tone) from an error's class and type (#3395).
 * Resolution order: userFixable rows, transient rows, serverFault, no class.
 */
function resolveGuideKeyTone(
  error: Pick<MessageError, 'type' | 'errorClass'> | null | undefined,
): { key: ErrorGuideKey; tone: ErrorGuideTone } {
  if (!error) return GENERIC_GUIDE;

  switch (error.errorClass) {
    case 'userFixable':
      if (error.type === 'AUTHENTICATION_ERROR')
        return { key: 'authentication', tone: 'red' };
      if (error.type === 'RATE_LIMIT_ERROR')
        return { key: 'quota', tone: 'red' };
      if (error.type === 'CONTEXT_LIMIT_ERROR')
        return { key: 'contextLimit', tone: 'red' };
      return { key: 'requestRejected', tone: 'red' };
    case 'transient':
      if (error.type === 'RATE_LIMIT_ERROR')
        return { key: 'rateLimit', tone: 'orange' };
      return { key: 'network', tone: 'orange' };
    case 'serverFault':
      return { key: 'serverFault', tone: 'orange' };
    default:
      return GENERIC_GUIDE;
  }
}

/**
 * Resolve the guide plus the action list for an error (#3397). Retry is part
 * of the actions only when `error.recoverable` is true.
 */
export function getErrorGuide(
  error:
    | (Pick<MessageError, 'type' | 'errorClass'> & { recoverable?: boolean })
    | null
    | undefined,
): ErrorGuide {
  const { key, tone } = resolveGuideKeyTone(error);
  return {
    key,
    tone,
    actions: GUIDE_ACTIONS[key].filter(
      (action) => action !== 'retry' || error?.recoverable === true,
    ),
  };
}
