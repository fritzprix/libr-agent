import { afterEach, describe, expect, it } from 'vitest';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  SESSION_API_KEY_FILE,
  readSessionApiKeyFromDir,
  sessionApiHeaders,
} from './session-api-key.mjs';

const VALID = `libr_${'A'.repeat(43)}`;
const dirs = [];

function tempDir() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'session-api-key.'));
  dirs.push(dir);
  return dir;
}

afterEach(() => {
  while (dirs.length) {
    fs.rmSync(dirs.pop(), { recursive: true, force: true });
  }
});

describe('readSessionApiKeyFromDir', () => {
  it('returns null when the file is missing', () => {
    expect(readSessionApiKeyFromDir(tempDir())).toBeNull();
  });

  it('returns the trimmed generated key', () => {
    const dir = tempDir();
    fs.writeFileSync(path.join(dir, SESSION_API_KEY_FILE), ` ${VALID}\n`);
    expect(readSessionApiKeyFromDir(dir)).toBe(VALID);
  });

  it('rejects a malformed key so a corrupt file cannot reopen the API', () => {
    const dir = tempDir();
    fs.writeFileSync(path.join(dir, SESSION_API_KEY_FILE), 'not-a-key\n');
    expect(readSessionApiKeyFromDir(dir)).toBeNull();
  });
});

describe('sessionApiHeaders', () => {
  it('sets Authorization Bearer and merges extra headers', () => {
    expect(
      sessionApiHeaders(VALID, { 'Content-Type': 'application/json' }),
    ).toEqual({
      Authorization: `Bearer ${VALID}`,
      'Content-Type': 'application/json',
    });
  });
});
