const { test } = require('node:test');
const assert = require('node:assert/strict');
const { spawnSync } = require('node:child_process');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const script = path.join(__dirname, 'smoke_matrix.cjs');

function userProfileDir() {
  const home = os.homedir();
  let base;
  if (process.platform === 'win32') {
    base = process.env.APPDATA || path.join(home, 'AppData', 'Roaming');
  } else if (process.platform === 'darwin') {
    base = path.join(home, 'Library', 'Application Support');
  } else {
    base = process.env.XDG_DATA_HOME || path.join(home, '.local', 'share');
  }
  return path.join(base, 'com.fritzprix.libragent');
}

function run(args) {
  return spawnSync(process.execPath, [script, ...args], {
    encoding: 'utf8',
    env: { ...process.env, LIBRAGENT_DATA_DIR: '' },
  });
}

test('refuses a user profile data dir', () => {
  const result = run(['--assistant', 'x', '--data-dir', userProfileDir()]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /user profile/);
});

test('refuses a user profile when only the path case differs', () => {
  const mixed = userProfileDir().replace(/com\.fritzprix\.libragent/i, 'Com.FritzPrix.LibrAgent');
  const result = run(['--assistant', 'x', '--data-dir', mixed]);
  if (process.platform === 'win32') {
    assert.equal(result.status, 2);
    assert.match(result.stderr, /user profile/);
  } else {
    assert.notEqual(result.status, 0);
  }
});

function writeDescriptor(dir, pid, port) {
  const name = `libragent_v2.dev.db.backend.${pid}.json`;
  fs.writeFileSync(
    path.join(dir, name),
    JSON.stringify({ pid, port, startedAtMs: Date.now() }),
  );
}

test('refuses an isolated dir with no backend descriptor', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  const result = run(['--assistant', 'x', '--data-dir', dir]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /No live backend descriptor/);
});

test('refuses a dir whose only backend descriptor has a dead pid', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  writeDescriptor(dir, 2147483647, 3999);
  const result = run(['--assistant', 'x', '--data-dir', dir]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /No live backend descriptor/);
});

test('uses the port of the one live backend descriptor', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  writeDescriptor(dir, process.pid, 3999);
  const result = run([
    '--assistant',
    'x',
    '--data-dir',
    dir,
    '--base-url',
    'http://127.0.0.1:3999',
  ]);
  // Passes port validation and runs the matrix; health fails fast because
  // nothing listens on 3999, so the run exits 1 with the descriptor port.
  assert.equal(result.status, 1);
  assert.match(result.stdout, /http:\/\/127\.0\.0\.1:3999/);
  assert.equal(result.stderr, '');
});

test('refuses a dir with two live backend descriptors and prints the pids', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  writeDescriptor(dir, process.pid, 3999);
  writeDescriptor(dir, process.ppid, 4000);
  const result = run(['--assistant', 'x', '--data-dir', dir]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /More than one live backend descriptor/);
  assert.match(result.stderr, new RegExp(String(process.pid)));
  assert.match(result.stderr, new RegExp(String(process.ppid)));
});

test('refuses a base-url whose port is not the live descriptor port', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  writeDescriptor(dir, process.pid, 3999);
  const result = run([
    '--assistant',
    'x',
    '--data-dir',
    dir,
    '--base-url',
    'http://127.0.0.1:3030',
  ]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /does not match/);
  assert.equal(result.stdout, '');
});

test('refuses a base-url that is not loopback even when the port matches', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'libr-smoke-'));
  writeDescriptor(dir, process.pid, 3999);
  const result = run([
    '--assistant',
    'x',
    '--data-dir',
    dir,
    '--base-url',
    'http://example.com:3999',
  ]);
  assert.equal(result.status, 2);
  assert.match(result.stderr, /loopback/);
  assert.equal(result.stdout, '');
});
