import { describe, expect, it } from 'vitest';

import type { MessageError } from '@/models/chat';
import { getErrorGuide } from '../errorGuide';

function err(
  type: MessageError['type'],
  errorClass?: MessageError['errorClass'],
): MessageError {
  return {
    displayMessage: 'raw',
    type,
    recoverable: true,
    errorClass,
    details: { originalError: {}, timestamp: '2026-12-11T00:00:00.000Z' },
  };
}

describe('getErrorGuide', () => {
  it('maps userFixable errors by type to red guides', () => {
    expect(getErrorGuide(err('AUTHENTICATION_ERROR', 'userFixable'))).toEqual({
      key: 'authentication',
      tone: 'red',
    });
    expect(getErrorGuide(err('RATE_LIMIT_ERROR', 'userFixable'))).toEqual({
      key: 'quota',
      tone: 'red',
    });
    expect(getErrorGuide(err('CONTEXT_LIMIT_ERROR', 'userFixable'))).toEqual({
      key: 'contextLimit',
      tone: 'red',
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'userFixable'))).toEqual({
      key: 'requestRejected',
      tone: 'red',
    });
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'userFixable'))).toEqual({
      key: 'requestRejected',
      tone: 'red',
    });
  });

  it('maps transient errors to orange guides', () => {
    expect(getErrorGuide(err('RATE_LIMIT_ERROR', 'transient'))).toEqual({
      key: 'rateLimit',
      tone: 'orange',
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'transient'))).toEqual({
      key: 'network',
      tone: 'orange',
    });
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'transient'))).toEqual({
      key: 'network',
      tone: 'orange',
    });
  });

  it('maps serverFault errors to the orange serverFault guide', () => {
    expect(getErrorGuide(err('AI_SERVICE_ERROR', 'serverFault'))).toEqual({
      key: 'serverFault',
      tone: 'orange',
    });
    expect(getErrorGuide(err('NETWORK_ERROR', 'serverFault'))).toEqual({
      key: 'serverFault',
      tone: 'orange',
    });
  });

  it('falls back to the generic red guide without an errorClass', () => {
    expect(getErrorGuide(err('AI_SERVICE_ERROR'))).toEqual({
      key: 'generic',
      tone: 'red',
    });
    expect(getErrorGuide(undefined)).toEqual({ key: 'generic', tone: 'red' });
    expect(getErrorGuide(null)).toEqual({ key: 'generic', tone: 'red' });
  });
});