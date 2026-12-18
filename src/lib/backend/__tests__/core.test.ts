import { describe, it, expect, vi, beforeEach } from 'vitest';
import { safeInvoke } from '../core';
import { invoke } from '@tauri-apps/api/core';
import { getLogger } from '@/lib/logger';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const mockDebug = vi.fn();
const mockError = vi.fn();

vi.mock('@/lib/logger', () => {
  return {
    getLogger: vi.fn(() => ({
      debug: vi.fn((...args) => mockDebug(...args)),
      error: vi.fn((...args) => mockError(...args)),
    })),
  };
});

const PROBE_CMD = 'e2e_take_invoke_failure';

/**
 * Route the mocked invoke: the #3604 fail-invoke probe answers `probe`
 * (an Error value = the probe command is absent and its invoke rejects),
 * every other command answers `real`.
 */
function routeInvoke(
  probe: unknown,
  real: unknown,
): (cmd: string) => Promise<unknown> {
  return async (cmd: string) => {
    if (cmd === PROBE_CMD) {
      if (probe instanceof Error) throw probe;
      return probe;
    }
    if (real instanceof Error) throw real;
    return real;
  };
}

describe('core backend module', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
    vi.mocked(getLogger).mockClear();
    mockDebug.mockClear();
    mockError.mockClear();
  });

  it('safeInvoke calls invoke successfully and logs debug', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(null, 'success result') as never,
    );
    const result = await safeInvoke('test_command', { arg1: 'value' });

    expect(result).toBe('success result');
    expect(invoke).toHaveBeenCalledWith('test_command', { arg1: 'value' });
    expect(mockDebug).toHaveBeenCalledWith('invoke', { cmd: 'test_command', args: { arg1: 'value' } });
  });

  it('safeInvoke passes empty object as default args', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(null, 'success') as never,
    );
    await safeInvoke('test_command');
    expect(invoke).toHaveBeenCalledWith('test_command', {});
    expect(mockDebug).toHaveBeenCalledWith('invoke', { cmd: 'test_command', args: undefined });
  });

  it('safeInvoke handles errors and logs error', async () => {
    const error = new Error('test error');
    vi.mocked(invoke).mockImplementation(routeInvoke(null, error) as never);

    await expect(safeInvoke('test_command')).rejects.toThrow('test error');
    expect(mockError).toHaveBeenCalledWith('invoke failed', { cmd: 'test_command', err: error });
  });
});

describe('safeInvoke fail-invoke injection (#3604)', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
    vi.mocked(getLogger).mockClear();
    mockDebug.mockClear();
    mockError.mockClear();
  });

  it('rejects before the real invoke when a failure is armed', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(true, 'success result') as never,
    );

    await expect(safeInvoke('test_command')).rejects.toThrow(
      'E2E injected failure for test_command',
    );
    expect(invoke).toHaveBeenCalledWith(PROBE_CMD, {
      command: 'test_command',
    });
    expect(invoke).not.toHaveBeenCalledWith('test_command', {});
  });

  it('passes through when the armed-failure probe is absent', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(new Error('command not found'), 'success result') as never,
    );

    const result = await safeInvoke('test_command');

    expect(result).toBe('success result');
    expect(invoke).toHaveBeenCalledWith('test_command', {});
  });

  it('passes through when nothing is armed', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(null, 'success result') as never,
    );

    const result = await safeInvoke('test_command');

    expect(result).toBe('success result');
  });
});