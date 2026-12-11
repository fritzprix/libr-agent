import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  isMcpServerTimeoutError,
  retryFailedMcpServers,
} from '../mcpServerFailureFeedback';

const mocks = vi.hoisted(() => ({
  safeInvoke: vi.fn(),
}));

vi.mock('@/lib/backend/core', () => ({
  safeInvoke: mocks.safeInvoke,
}));

describe('isMcpServerTimeoutError', () => {
  it('classifies timeout wording, including the session wait-budget degrade', () => {
    expect(isMcpServerTimeoutError('stdio server timed out after 30s')).toBe(
      true,
    );
    expect(isMcpServerTimeoutError('connection timeout')).toBe(true);
    expect(
      isMcpServerTimeoutError(
        'MCP server startup/tool discovery timed out after 60s; session continues without this server',
      ),
    ).toBe(true);
  });

  it('does not classify non-timeout errors', () => {
    expect(isMcpServerTimeoutError('connection refused')).toBe(false);
    expect(isMcpServerTimeoutError('HTTP 503')).toBe(false);
  });
});

describe('retryFailedMcpServers', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.safeInvoke.mockResolvedValue(null);
  });

  it('retries each failed server once with its name', async () => {
    await retryFailedMcpServers('sess-1', ['a', 'b']);

    expect(mocks.safeInvoke).toHaveBeenCalledTimes(2);
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 'sess-1',
      serverName: 'a',
    });
    expect(mocks.safeInvoke).toHaveBeenCalledWith('retry_session_mcp_server', {
      sessionId: 'sess-1',
      serverName: 'b',
    });
  });

  it('makes no call when no server failed', async () => {
    await retryFailedMcpServers('sess-1', []);

    expect(mocks.safeInvoke).not.toHaveBeenCalled();
  });

  it('propagates a rejected retry call to the caller', async () => {
    mocks.safeInvoke.mockRejectedValue(new Error('no proxy for session'));

    await expect(retryFailedMcpServers('sess-1', ['a'])).rejects.toThrow(
      'no proxy for session',
    );
  });
});