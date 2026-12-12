import type { MessageError, MessageErrorType } from '@/models/chat';

/** Stored summary of the error that ended a session turn (#3399). Mirrors the
 * Rust `SessionLastError`; never carries provider raw text. */
export interface StoredSessionLastError {
  errorType: MessageErrorType;
  errorClass?: 'userFixable' | 'transient' | 'serverFault' | null;
  errorCode?: string | null;
  recoverable?: boolean;
}

/** Rebuild the session-level error bubble from the stored summary (#3399).
 *
 * Returns `null` when there is nothing to rebuild: a missing summary or one
 * without `errorType`. The stored `recoverable` is returned as-is (it decides
 * the Retry button); only when it is absent does this fall back to `true`,
 * the value `buildMessageError` gives a plain string error. */
export function messageErrorFromLastError(
  lastError: StoredSessionLastError | null | undefined,
): MessageError | null {
  if (!lastError || !lastError.errorType) {
    return null;
  }
  return {
    type: lastError.errorType,
    displayMessage: '',
    recoverable: lastError.recoverable ?? true,
    errorClass: lastError.errorClass ?? undefined,
    details: {
      originalError: null,
      errorCode: lastError.errorCode ?? undefined,
      timestamp: new Date().toISOString(),
    },
  };
}
