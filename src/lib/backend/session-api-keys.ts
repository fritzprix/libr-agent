import { safeInvoke } from './core';

export interface PendingPairingInfo {
  id: string;
  name: string;
  expiresInSeconds: number;
}

export interface IssuedApiKeySummary {
  id: string;
  name: string;
  createdAt: string;
  revokedAt?: string | null;
}

/**
 * Checks if there is any pending Session API pairing request.
 */
export async function getPendingSessionApiPairing(): Promise<PendingPairingInfo | null> {
  return safeInvoke<PendingPairingInfo | null>(
    'get_pending_session_api_pairing',
  );
}

/**
 * Approves a pending pairing request by verifying the 6-character code (xxx-yyy).
 */
export async function approveSessionApiPairing(
  code: string,
): Promise<IssuedApiKeySummary> {
  return safeInvoke<IssuedApiKeySummary>('approve_session_api_pairing', {
    code,
  });
}

/**
 * Rejects or cancels the currently pending pairing request.
 */
export async function rejectSessionApiPairing(): Promise<void> {
  return safeInvoke<void>('reject_session_api_pairing');
}

/** Machine-readable pairing failure code from the Rust `PairingError`. */
export interface PairingErrorPayload {
  code: string;
  message: string;
}

/**
 * Parses a pairing failure into a stable code + display message (#3582).
 * The Rust command rejects with a serialized `PairingError` JSON string;
 * anything else falls back to `code: "unknown"` with the raw message so a
 * reworded backend sentence can never break error classification.
 */
export function parsePairingError(err: unknown): PairingErrorPayload {
  const raw =
    err instanceof Error
      ? err.message
      : typeof err === 'string'
        ? err
        : String(err);
  try {
    const parsed: unknown = JSON.parse(raw);
    if (
      typeof parsed === 'object' &&
      parsed !== null &&
      typeof (parsed as PairingErrorPayload).code === 'string' &&
      typeof (parsed as PairingErrorPayload).message === 'string'
    ) {
      return parsed as PairingErrorPayload;
    }
  } catch {
    // Not a serialized PairingError; fall through to the raw message.
  }
  return { code: 'unknown', message: raw };
}

/**
 * Lists all issued Session API keys with their names and revocation status.
 */
export async function listSessionApiKeys(): Promise<IssuedApiKeySummary[]> {
  return safeInvoke<IssuedApiKeySummary[]>('list_session_api_keys');
}

/**
 * Revokes/deletes an issued Session API key by ID.
 */
export async function revokeSessionApiKey(id: string): Promise<void> {
  return safeInvoke<void>('revoke_session_api_key', { id });
}
