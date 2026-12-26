// Shared Session API auth helpers for CI / isolated-profile clients.
// After #3786 / #3795 the HTTP Session API is default-deny: every `/api/*`
// request (including GET /api/health) needs `Authorization: Bearer`. Isolated
// profiles persist the owner key as `session_api_key` under LIBRAGENT_DATA_DIR
// (same directory as e2e_control.cap). The debug e2e-control plane stays on
// the capability header and is not behind Bearer.
import fs from 'node:fs';
import path from 'node:path';

export const SESSION_API_KEY_FILE = 'session_api_key';
export const SESSION_API_KEY_RE = /^libr_[0-9A-Za-z]{43}$/;

export function readSessionApiKeyFromDir(dataDir) {
  const keyPath = path.join(dataDir, SESSION_API_KEY_FILE);
  if (!fs.existsSync(keyPath)) return null;
  const key = fs.readFileSync(keyPath, 'utf8').trim();
  return SESSION_API_KEY_RE.test(key) ? key : null;
}

export function sessionApiHeaders(apiKey, extra = {}) {
  return {
    Authorization: `Bearer ${apiKey}`,
    ...extra,
  };
}
