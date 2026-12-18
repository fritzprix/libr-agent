import { describe, expect, it } from 'vitest';

import { summarizeApprovalArguments } from '../approval-arguments';

describe('summarizeApprovalArguments', () => {
  it('returns a one-line command preview for shell tools', () => {
    expect(
      summarizeApprovalArguments('runShell', {
        command: 'echo hi',
        timeout: 30,
      }),
    ).toEqual({ kind: 'command', text: 'echo hi' });
  });

  it('matches namespaced shell tool names by last segment', () => {
    expect(
      summarizeApprovalArguments('workspace__runInPersistentShell', {
        command: 'ls -la',
      }),
    ).toEqual({ kind: 'command', text: 'ls -la' });
  });

  it('flattens multi-line commands and truncates long ones', () => {
    const long = 'set -euo pipefail\n' + 'x'.repeat(200);
    const summary = summarizeApprovalArguments('runShell', { command: long });
    expect(summary?.kind).toBe('command');
    expect(summary?.text).toHaveLength(120);
    expect(summary?.text.startsWith('set -euo pipefail ')).toBe(true);
    expect(summary?.text.endsWith('…')).toBe(true);
    expect(summary?.text).not.toContain('\n');
  });

  it('falls back to other command keys', () => {
    expect(
      summarizeApprovalArguments('spawnProcess', { script: 'make build' }),
    ).toEqual({ kind: 'command', text: 'make build' });
  });

  it('returns null for shell tools without a command value', () => {
    expect(summarizeApprovalArguments('runShell', { cwd: '/tmp' })).toBeNull();
  });

  it('returns a path summary for file tools', () => {
    expect(
      summarizeApprovalArguments('workspace__writeFile', {
        path: 'src/index.ts',
        content: 'x',
      }),
    ).toEqual({ kind: 'path', text: 'src/index.ts' });
  });

  it('returns null for non-object arguments', () => {
    expect(summarizeApprovalArguments('runShell', 'rm -rf /')).toBeNull();
    expect(summarizeApprovalArguments('runShell', null)).toBeNull();
    expect(summarizeApprovalArguments('runShell', ['a'])).toBeNull();
  });

  it('returns null when no known key carries a value', () => {
    expect(
      summarizeApprovalArguments('tool__registerServer', { name: 'svc' }),
    ).toBeNull();
  });
});