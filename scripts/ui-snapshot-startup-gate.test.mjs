import { describe, expect, it } from 'vitest';
import {
  STARTUP_GATE_ERROR,
  STARTUP_GATE_PROGRESS,
  STARTUP_GATE_SELECTORS,
  visibleStartupGateTestId,
} from './ui-snapshot-startup-gate.mjs';

describe('visibleStartupGateTestId', () => {
  it('returns null when no elements are present', () => {
    expect(visibleStartupGateTestId({ elements: [] })).toBeNull();
    expect(visibleStartupGateTestId({})).toBeNull();
    expect(visibleStartupGateTestId(null)).toBeNull();
  });

  it('returns the testid of a visible error gate', () => {
    expect(
      visibleStartupGateTestId({
        elements: [{ testId: 'startup-gate-error', visible: true }],
      }),
    ).toBe('startup-gate-error');
  });

  it('returns the testid of a visible progress gate', () => {
    expect(
      visibleStartupGateTestId({
        elements: [{ testId: 'startup-gate-progress', visible: true }],
      }),
    ).toBe('startup-gate-progress');
  });

  it('ignores hidden gates so a remounted ready view is not treated as leftover', () => {
    expect(
      visibleStartupGateTestId({
        elements: [{ testId: 'startup-gate-error', visible: false }],
      }),
    ).toBeNull();
  });

  it('treats a missing visible flag as visible', () => {
    expect(
      visibleStartupGateTestId({
        elements: [{ testId: 'startup-gate-error' }],
      }),
    ).toBe('startup-gate-error');
  });
});

describe('STARTUP_GATE_SELECTORS', () => {
  it('covers both gate views the runner must dismiss after respond-invoke DELETE', () => {
    expect(STARTUP_GATE_SELECTORS).toEqual([
      STARTUP_GATE_ERROR,
      STARTUP_GATE_PROGRESS,
    ]);
  });
});
