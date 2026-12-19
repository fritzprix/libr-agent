#!/usr/bin/env node
/**
 * Release freeze gate — verify the artifact we ship, not a debug build.
 *
 * The E2E control plane is compiled out of release binaries
 * (src-tauri/src/server/routes.rs gates it behind debug_assertions), so the
 * existing smoke matrix only ever proved something about a debug build. The
 * Session API is NOT gated (src-tauri/src/lib.rs declares `pub mod server;`
 * unconditionally), so a release build can be verified end to end over HTTP.
 *
 * This runner does, in order:
 *   1. start the local mock LLM server (no API key needed in CI)
 *   2. launch the RELEASE binary in an isolated profile
 *   3. assert provenance: buildSha == the frozen SHA, buildDirty == false
 *   4. assert the gate: /api/e2e-control/status must be 404 on a release build
 *      (a 200 means debug code leaked in — the #3653/#3664 regression guard)
 *   5. run the smoke matrix over the Session API (yolo fallback, which
 *      smoke_matrix.cjs already defines as a pass on release, not a failure)
 *   6. write a durable results record and exit non-zero on any failure
 *
 * Usage:
 *   node scripts/release-freeze-gate.mjs --out <dir> --expect-sha <sha>
 *   node scripts/release-freeze-gate.mjs --out <dir> --expect-sha <sha> --skip-smoke
 *
 * The build itself is the caller's job (CI runs `pnpm tauri build --no-bundle`
 * first); this script only verifies the produced binary.
 */

import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createMockLlmServer, MOCK_MODEL } from './ci-mock-llm-server.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, '..');
const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';

function arg(name, fallback = null) {
  const i = process.argv.indexOf(`--${name}`);
  if (i !== -1 && process.argv[i + 1]) return process.argv[i + 1];
  return process.env[name.replace(/-/g, '_').toUpperCase()] ?? fallback;
}
const hasFlag = (name) => process.argv.includes(`--${name}`);

const outDir = path.resolve(arg('out', path.join(root, '.libragent', 'tmp', 'release-gate')));
const dataDir = path.join(outDir, 'libragent');
const expectSha = arg('expect-sha');
const skipSmoke = hasFlag('skip-smoke');
const timeoutSec = Number(arg('timeout', '180'));
const startupSec = Number(arg('startup-timeout', '120'));

fs.mkdirSync(dataDir, { recursive: true });

const results = [];
function record(step, ok, evidence) {
  results.push({ step, ok, evidence });
  const line = `| ${step} | ${ok ? 'PASS' : 'FAIL'} | ${evidence} |`;
  console.log(line);
  if (process.env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n`);
  }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function summary(line) {
  console.log(line);
  if (process.env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n`);
  }
}

async function request(url, init = {}) {
  const response = await fetch(url, { ...init, signal: AbortSignal.timeout(20_000) });
  const text = await response.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    /* non-JSON body is fine for the status assertions */
  }
  return { status: response.status, json, text };
}

/** Locate the live backend descriptor the running instance publishes. */
function findBackendDescriptor(dir) {
  let entries;
  try {
    entries = fs.readdirSync(dir);
  } catch {
    return null;
  }
  const live = [];
  for (const name of entries) {
    if (!name.includes('.backend.') || !name.endsWith('.json')) continue;
    const match = /\.backend\.(\d+)\.json$/.exec(name);
    if (!match) continue;
    const pid = Number(match[1]);
    try {
      process.kill(pid, 0);
    } catch {
      continue; // stale record from a dead pid
    }
    live.push({ name, pid, port: Number(JSON.parse(fs.readFileSync(path.join(dir, name), 'utf8')).port) });
  }
  return live.length === 1 ? live[0] : live.length > 1 ? live : null;
}

async function main() {
  summary('## Release freeze gate\n');
  summary(`| Check | Result | Evidence |`);
  summary(`| --- | --- | --- |`);

  const binaryName = isWindows ? 'libragent.exe' : 'libragent';
  const binary = path.join(root, 'src-tauri', 'target', 'release', binaryName);
  if (!fs.existsSync(binary)) {
    record('build', false, `release binary not found at ${binary} — run \`pnpm tauri build --no-bundle\` first`);
    return 1;
  }
  record('build', true, `release binary present: ${path.relative(root, binary)}`);

  if (!expectSha) {
    record('provenance', false, 'no --expect-sha supplied; cannot confirm the frozen commit is in the build');
    return 1;
  }

  // 1. Mock LLM so the smoke matrix needs no API key in CI.
  const mock = createMockLlmServer();
  const mockBaseUrl = await mock.start();
  summary(`Mock LLM server: ${mockBaseUrl}`);

  const env = {
    ...process.env,
    LIBRAGENT_DATA_DIR: dataDir,
    LIBRAGENT_E2E_CONTROL: '1',
    LIBRAGENT_E2E_MOCK_KEYCHAIN: 'succeed',
    LIBRAGENT_LLM_PROVIDER: 'openai',
    LIBRAGENT_LLM_MODEL: MOCK_MODEL,
    LIBRAGENT_LLM_API_KEY: 'ci-mock-key',
    LIBRAGENT_LLM_BASE_URL: mockBaseUrl,
  };
  if (isWindows) {
    env.USERPROFILE = path.join(outDir, 'profile');
    env.APPDATA = path.join(outDir, 'profile', 'AppData', 'Roaming');
    env.LOCALAPPDATA = path.join(outDir, 'profile', 'AppData', 'Local');
  } else {
    env.HOME = path.join(outDir, 'home');
    if (isMac) env.CFFIXED_USER_HOME = env.HOME;
  }

  // 2. Launch the release binary. On Linux the GUI needs a display.
  const logPath = path.join(outDir, 'app.log');
  const logFd = fs.openSync(logPath, 'w');
  const [command, args] =
    !isWindows && !isMac
      ? ['xvfb-run', ['-a', '-f', path.join(outDir, 'Xauthority'), '-s', '-screen 0 1280x1024x24',
         'dbus-run-session', '--', binary]]
      : [binary, []];

  const child = spawn(command, args, {
    cwd: root,
    env,
    detached: !isWindows,
    stdio: ['ignore', logFd, logFd],
  });
  let exited = null;
  child.on('error', (e) => { exited = e.message; });
  child.on('exit', (code, signal) => { exited = `code=${code} signal=${signal}`; });
  const alive = () => {
    if (exited !== null) throw new Error(`app exited early: ${exited}`);
  };

  let exitCode = 0;
  try {
    // Wait for the backend descriptor, then for health.
    let descriptor = null;
    const deadline = Date.now() + startupSec * 1000;
    while (Date.now() < deadline) {
      alive();
      const found = findBackendDescriptor(dataDir);
      if (found && !Array.isArray(found)) {
        descriptor = found;
        break;
      }
      await sleep(2000);
    }
    if (!descriptor) throw new Error(`no live backend descriptor in ${dataDir} within ${startupSec}s`);

    const baseUrl = `http://127.0.0.1:${descriptor.port}`;
    let health = null;
    const healthDeadline = Date.now() + 60_000;
    while (Date.now() < healthDeadline) {
      alive();
      try {
        const res = await request(`${baseUrl}/api/health`);
        if (res.status === 200 && res.json) {
          health = res;
          break;
        }
      } catch { /* not up yet */ }
      await sleep(2000);
    }
    if (!health) throw new Error('GET /api/health never returned 200');

    // 3. Provenance: the frozen commit must be the one in the build.
    const builtSha = String(health.json.buildSha ?? '');
    const dirty = health.json.buildDirty;
    record('provenance.buildSha',
      builtSha.startsWith(expectSha) || expectSha.startsWith(builtSha),
      `build reports ${builtSha || '(none)'}, expected ${expectSha}`);
    record('provenance.buildDirty', dirty === false, `buildDirty=${JSON.stringify(dirty)}`);

    // 4. The gate itself: a release build must NOT expose the control plane.
    //    The documented contract (libr-e2e-verify/SKILL.md:38) treats BOTH 404
    //    and 405 as "absent"; only a 200 means debug code leaked in.
    const control = await request(`${baseUrl}/api/e2e-control/status`);
    record('gate.e2e-control-absent', control.status === 404 || control.status === 405,
      `GET /api/e2e-control/status -> ${control.status} (expected 404 or 405; 200 means debug code leaked into the release build)`);

    // 5. Session lifecycle over the ungated Session API. The assistant config
    //    ids are per-install UUIDs, so discover one instead of hardcoding it.
    if (skipSmoke) {
      record('smoke', true, 'skipped via --skip-smoke');
    } else {
      let assistantId = arg('assistant');
      if (!assistantId) {
        const assistants = await request(`${baseUrl}/api/assistants`);
        const list = Array.isArray(assistants.json) ? assistants.json
          : Array.isArray(assistants.json?.assistants) ? assistants.json.assistants : [];
        const preferred = list.find((a) => String(a.name ?? '').toLowerCase().includes('master'));
        assistantId = (preferred ?? list[0])?.id;
      }
      if (!assistantId) {
        record('smoke', false, 'GET /api/assistants returned no assistant and no --assistant was supplied');
      } else {
        summary(`\nRunning smoke matrix against ${baseUrl} with assistant ${assistantId} ...\n`);
        const matrix = path.join(root, '.agents', 'skills', 'libr-e2e-verify', 'scripts', 'smoke_matrix.cjs');
        // Must be async: execFileSync would block this event loop and the
        // in-process mock LLM server could not accept the app's completion
        // request, so the turn would hang until the smoke timeout cancelled it.
        const smoke = await new Promise((resolve) => {
          const proc = spawn(process.execPath,
            [matrix, '--data-dir', dataDir, '--base-url', baseUrl, '--assistant', assistantId,
             '--execution-mode', 'yolo', '--timeout', String(timeoutSec)],
            { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] });
          let stdout = '';
          let stderr = '';
          proc.stdout.on('data', (d) => { stdout += d; });
          proc.stderr.on('data', (d) => { stderr += d; });
          const killer = setTimeout(() => proc.kill('SIGTERM'), (timeoutSec + 120) * 1000);
          proc.on('close', (code) => {
            clearTimeout(killer);
            resolve({ code, stdout, stderr });
          });
        });
        fs.writeFileSync(path.join(outDir, 'smoke-matrix.txt'), smoke.stdout + smoke.stderr);
        const failed = smoke.code !== 0 || /\bFAIL\b/.test(smoke.stdout);
        record('smoke', !failed,
          failed
            ? `smoke matrix exited ${smoke.code}; ${smoke.stdout.trim().split('\n').slice(-3).join(' | ')}`
            : 'all smoke steps passed');
      }
    }
  } catch (error) {
    record('runtime', false, error.message);
    exitCode = 1;
  } finally {
    if (child.pid && exited === null) {
      try {
        if (isWindows) execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
        else process.kill(-child.pid, 'SIGTERM');
      } catch { /* already gone */ }
    }
  }

  const passed = results.every((r) => r.ok);
  const recordPath = path.join(outDir, 'release-freeze-record.json');
  fs.writeFileSync(recordPath, JSON.stringify({
    generatedAt: new Date().toISOString(),
    expectSha,
    binary: path.relative(root, binary),
    passed,
    results,
  }, null, 2));
  summary(`\nResults record: ${path.relative(root, recordPath)}`);
  summary(`\n**Verdict: ${passed ? 'PASS' : 'FAIL'}**`);

  if (!passed) exitCode = 1;
  return exitCode;
}

main()
  .then((code) => process.exit(code))
  .catch((error) => {
    console.error(error);
    process.exit(1);
  });