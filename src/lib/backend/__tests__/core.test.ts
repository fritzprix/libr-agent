import { describe, it, expect, vi, beforeEach } from 'vitest';
import { safeInvoke } from '../core';
import { invoke } from '@tauri-apps/api/core';
import { getLogger } from '@/lib/logger';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

/**
 * The debug E2E bridge flag (#3646 G1.1). The fail-invoke probe only runs
 * while it is true, so tests opt in explicitly instead of silently paying an
 * extra IPC round trip for every call.
 */
let mockBridgeActive = false;

vi.mock('@/lib/e2e-ui-bridge', () => ({
  isE2eBridgeActive: () => mockBridgeActive,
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
const RESPOND_CMD = 'e2e_take_invoke_response';

/**
 * Route the mocked invoke: the #3604 fail-invoke probe answers `probe`
 * (an Error value = the probe command is absent and its invoke rejects),
 * the #3798 canned-response probe answers `respond` (default null = nothing
 * armed; an Error value = the probe command is absent), and every other
 * command answers `real`.
 */
function routeInvoke(
  probe: unknown,
  real: unknown,
  respond: unknown = null,
): (cmd: string) => Promise<unknown> {
  return async (cmd: string) => {
    if (cmd === PROBE_CMD) {
      if (probe instanceof Error) throw probe;
      return probe;
    }
    if (cmd === RESPOND_CMD) {
      if (respond instanceof Error) throw respond;
      return respond;
    }
    if (real instanceof Error) throw real;
    return real;
  };
}

describe('core backend module', () => {
  beforeEach(() => {
    // Production default: no debug E2E control plane attached (#3646 G1.1).
    mockBridgeActive = false;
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

  it('skips the fail-invoke probe while the e2e bridge is inactive (#3646 G1.1)', async () => {
    // The armed probe answers `true`, so an ungated probe would turn this
    // call into an injected failure instead of the real result.
    vi.mocked(invoke).mockImplementation(
      routeInvoke(true, 'success result') as never,
    );

    const result = await safeInvoke('test_command');

    expect(result).toBe('success result');
    expect(invoke).not.toHaveBeenCalledWith(PROBE_CMD, {
      command: 'test_command',
    });
  });
});

describe('safeInvoke fail-invoke injection (#3604)', () => {
  beforeEach(() => {
    // The injection only exists while the debug E2E control plane is active.
    mockBridgeActive = true;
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

describe('safeInvoke canned-response injection (#3798)', () => {
  beforeEach(() => {
    // The injection only exists while the debug E2E control plane is active.
    mockBridgeActive = true;
    vi.mocked(invoke).mockReset();
    vi.mocked(getLogger).mockClear();
    mockDebug.mockClear();
    mockError.mockClear();
  });

  it('returns the armed response instead of running the real invoke', async () => {
    const canned = [
      { var: 'LIBRAGENT_DATA_DIR', path: '/tmp/x', reason: 'shared_writable' },
    ];
    vi.mocked(invoke).mockImplementation(
      routeInvoke(null, 'success result', canned) as never,
    );

    const result = await safeInvoke('get_startup_path_warnings');

    expect(result).toEqual(canned);
    expect(invoke).toHaveBeenCalledWith(RESPOND_CMD, {
      command: 'get_startup_path_warnings',
    });
    expect(invoke).not.toHaveBeenCalledWith('get_startup_path_warnings', {});
  });

  it('passes through when no response is armed', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(null, 'success result', null) as never,
    );

    const result = await safeInvoke('test_command');

    expect(result).toBe('success result');
    expect(invoke).toHaveBeenCalledWith('test_command', {});
  });

  it('passes through when the response probe command is absent', async () => {
    vi.mocked(invoke).mockImplementation(
      routeInvoke(
        null,
        'success result',
        new Error('command not found'),
      ) as never,
    );

    const result = await safeInvoke('test_command');

    expect(result).toBe('success result');
    expect(invoke).toHaveBeenCalledWith('test_command', {});
  });
});