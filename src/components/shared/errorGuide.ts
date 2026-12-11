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

export interface ErrorGuide {
  key: ErrorGuideKey;
  tone: ErrorGuideTone;
}

const GENERIC_GUIDE: ErrorGuide = { key: 'generic', tone: 'red' };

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
export function getErrorGuide(
  error: Pick<MessageError, 'type' | 'errorClass'> | null | undefined,
): ErrorGuide {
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