import { describe, expect, it } from 'vitest';

import type { MessageError } from '@/models/chat';
import { getErrorGuide } from '../errorGuide';

function err(
  type: MessageError['type'],
  errorClass?: MessageError['errorClass'],
  recoverable = true,
): MessageError {
  return {
    displayMessage: 'raw',
    type,
    recoverable,
    errorClass,
    details: { originalError: {}, timestamp: '2026-12-11T00:00:00.000Z' },
  };
}

describe('getErrorGuide', () => {
  it('maps userFixable errors by type to red guides', () => {
    expect(getErrorGuide(err('AUTHENTICATION_ERROR', 'userFixable'))).toEqual({
      key: 'authentication',
      tone: 'red',
      actions: ['openSettings'],
    });
    expect(getErrorGuide(err('RATE_LIMIT_ERROR', 'userFixable'))).toEqual({
      key: 'quota',
      tone: 'red',
      actions: ['changeModel', 'openSettings'],
    });
    expect(getErrorGuide(err('CONTEXT_LIMIT_ERROR', 'userFixable'))).toEqual({
      key: 'contextLimit',
      tone: 'red',
      actions: ['changeModel', 'openSettings'],
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'userFixable'))).toEqual({
      key: 'requestRejected',
      tone: 'red',
      actions: ['changeModel', 'openSettings'],
    });
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'userFixable'))).toEqual({
      key: 'requestRejected',
      tone: 'red',
      actions: ['changeModel', 'openSettings'],
    });
  });

  it('maps transient errors to orange guides', () => {
    expect(getErrorGuide(err('RATE_LIMIT_ERROR', 'transient'))).toEqual({
      key: 'rateLimit',
      tone: 'orange',
      actions: ['retry'],
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'transient'))).toEqual({
      key: 'network',
      tone: 'orange',
      actions: ['retry'],
    });
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'transient'))).toEqual({
      key: 'network',
      tone: 'orange',
      actions: ['retry'],
    });
  });

  it('maps serverFault errors to the orange serverFault guide', () => {
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'serverFault'))).toEqual({
      key: 'serverFault',
      tone: 'orange',
      actions: ['retry', 'changeModel'],
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'serverFault'))).toEqual({
      key: 'serverFault',
      tone: 'orange',
      actions: ['retry', 'changeModel'],
    });
  });

  it('falls back to the generic red guide without an errorClass', () => {
    expect(getErrorGuide(err('AI_SERVICE_ERROR'))).toEqual({
      key: 'generic',
      tone: 'red',
      actions: ['retry'],
    });
    // Without an error object there is nothing recoverable to retry.
    expect(getErrorGuide(undefined)).toEqual({
      key: 'generic',
      tone: 'red',
      actions: [],
    });
    expect(getErrorGuide(null)).toEqual({
      key: 'generic',
      tone: 'red',
      actions: [],
    });
  });

  it('drops the retry action when the error is not recoverable (#3397)', () => {
    expect(
      getErrorGuide(err('RATE_LIMIT_ERROR', 'transient', false)),
    ).toEqual({
      key: 'rateLimit',
      tone: 'orange',
      actions: [],
    });
    expect(
      getErrorGuide(err('AI_SERVICE_ERROR', 'serverFault', false)),
    ).toEqual({
      key: 'serverFault',
      tone: 'orange',
      actions: ['changeModel'],
    });
    expect(getErrorGuide(err('AI_SERVICE_ERROR', undefined, false))).toEqual({
      key: 'generic',
      tone: 'red',
      actions: [],
    });
  });
});