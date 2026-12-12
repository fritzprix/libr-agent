import { describe, expect, it } from 'vitest';

import { messageErrorFromLastError } from '../session-last-error';

describe('messageErrorFromLastError', () => {
  it('returns null for a missing summary', () => {
    expect(messageErrorFromLastError(null)).toBeNull();
    expect(messageErrorFromLastError(undefined)).toBeNull();
  });

  it('returns null when the stored summary has no errorType', () => {
    expect(
      messageErrorFromLastError({
        errorType: undefined as never,
        recoverable: true,
      }),
    ).toBeNull();
  });

  it('rebuilds the guide fields and keeps the stored recoverable', () => {
    const error = messageErrorFromLastError({
      errorType: 'AUTHENTICATION_ERROR',
      errorClass: 'userFixable',
      errorCode: 'KEY_EXPIRED',
      recoverable: false,
    });

    expect(error).toEqual({
      type: 'AUTHENTICATION_ERROR',
      displayMessage: '',
      recoverable: false,
      errorClass: 'userFixable',
      details: {
        originalError: null,
        errorCode: 'KEY_EXPIRED',
        timestamp: error?.details?.timestamp,
      },
    });
  });

  it('returns the stored recoverable as-is, not a value derived from the class', () => {
    const unrecoverable = messageErrorFromLastError({
      errorType: 'AI_SERVICE_ERROR',
      errorClass: 'serverFault',
      recoverable: false,
    });
    const recoverable = messageErrorFromLastError({
      errorType: 'AI_SERVICE_ERROR',
      errorClass: 'serverFault',
      recoverable: true,
    });

    expect(unrecoverable?.recoverable).toBe(false);
    expect(recoverable?.recoverable).toBe(true);
  });

  it('defaults recoverable to true when the stored value has none', () => {
    const error = messageErrorFromLastError({
      errorType: 'NETWORK_ERROR',
      errorClass: null,
      errorCode: null,
    });

    expect(error?.recoverable).toBe(true);
    expect(error?.errorClass).toBeUndefined();
    expect(error?.details?.errorCode).toBeUndefined();
  });
});