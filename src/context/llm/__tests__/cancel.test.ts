import { describe, it, expect } from 'vitest';
import { isWorkflowCancelledError } from '../types';

describe('isWorkflowCancelledError', () => {
  it('returns true for workflow cancelled shaped errors', () => {
    expect(isWorkflowCancelledError(new Error('Workflow was cancelled'))).toBe(
      true,
    );
    expect(
      isWorkflowCancelledError({ displayMessage: 'LLM response superseded' }),
    ).toBe(true);
    expect(
      isWorkflowCancelledError(
        new Error('UI tool result orphaned (workflow inactive)'),
      ),
    ).toBe(true);
  });

  it('returns false for unrelated workflow errors', () => {
    expect(
      isWorkflowCancelledError(new Error('Workflow failed unexpectedly')),
    ).toBe(false);
  });
});
