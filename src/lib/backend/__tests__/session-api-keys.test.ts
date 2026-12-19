import { describe, it, expect, vi, beforeEach } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { approveSessionApiPairing, parsePairingError } from '../session-api-keys';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

vi.mock('@/lib/logger', () => {
  return {
    getLogger: vi.fn(() => ({
      debug: vi.fn(),
      error: vi.fn(),
      info: vi.fn(),
      warn: vi.fn(),
    })),
  };
});

describe('approveSessionApiPairing error classification (#3582)', () => {
  beforeEach(() => {
    vi.mocked(invoke).mockReset();
  });

  // The Rust command rejects with a serialized PairingError JSON string
  // (src-tauri/src/commands/session_api_key_commands.rs) — the value Tauri
  // delivers to invoke()'s rejection for `Result<_, String>`. These tests
  // exercise the REAL safeInvoke chain; mocking approveSessionApiPairing
  // itself hid the "[object Object]" serialization bug in the #3624
  // gatekeeper review (a Serialize struct error reaches JS as a plain
  // object, and safeInvoke stringifies it, losing the code).
  it('classifies a serialized PairingError rejection by code', async () => {
    vi.mocked(invoke).mockRejectedValueOnce(
      JSON.stringify({
        code: 'invalid_code',
        message: 'Incorrect code. Attempts remaining: 2',
      }),
    );

    const error = await approveSessionApiPairing('xxx-yyy').catch((err) => err);

    expect(parsePairingError(error)).toEqual({
      code: 'invalid_code',
      message: 'Incorrect code. Attempts remaining: 2',
    });
  });

  it('falls back to unknown with the raw message for non-pairing errors', async () => {
    vi.mocked(invoke).mockRejectedValueOnce('backend unavailable');

    const error = await approveSessionApiPairing('xxx-yyy').catch((err) => err);

    expect(parsePairingError(error)).toEqual({
      code: 'unknown',
      message: 'backend unavailable',
    });
  });
});