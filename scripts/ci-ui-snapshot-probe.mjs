// CI-only probe: launch the debug build in an isolated profile, wait for the
// UI, capture it through /api/e2e-control/ui/screenshot, then kill only the
// process tree started here. Usage: node <this> <output-dir>
import { execFileSync, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';

if (!process.env.CI || !process.argv[2]) {
  throw new Error('usage (CI only): ci-ui-snapshot-probe.mjs <output-dir>');
}
const out = path.resolve(process.argv[2]);
fs.mkdirSync(out, { recursive: true });
const root = fs.mkdtempSync(
  path.join(process.env.RUNNER_TEMP || os.tmpdir(), 'iso.'),
);
const dataDir = path.join(root, 'libragent');

function dir(...parts) {
  const full = path.join(root, ...parts);
  fs.mkdirSync(full, { recursive: true });
  return full;
}

const env = {
  ...process.env,
  LIBRAGENT_DATA_DIR: dir('libragent'),
  LIBRAGENT_E2E_CONTROL: '1',
  LIBRAGENT_E2E_MOCK_KEYCHAIN: 'succeed',
};
if (isWindows) {
  env.USERPROFILE = dir('profile');
  env.APPDATA = dir('profile', 'AppData', 'Roaming');
  env.LOCALAPPDATA = dir('profile', 'AppData', 'Local');
} else {
  env.HOME = dir('home');
  // CoreFoundation resolves the home directory without reading HOME.
  if (isMac) env.CFFIXED_USER_HOME = env.HOME;
}
if (process.platform === 'linux') {
  env.XDG_DATA_HOME = dir('data');
  env.XDG_CONFIG_HOME = dir('config');
  env.XDG_CACHE_HOME = dir('cache');
  env.XDG_STATE_HOME = dir('state');
  env.XDG_RUNTIME_DIR = dir('run');
  fs.chmodSync(env.XDG_RUNTIME_DIR, 0o700);
}

// OS APIs may resolve the user profile without reading the variables above.
// Record which of the runner account's real locations the launch creates.
const realHome = os.userInfo().homedir;
const realCandidates = (
  isWindows
    ? ['AppData/Local', 'AppData/Roaming', '']
    : isMac
      ? [
          'Library/Application Support',
          'Library/Caches',
          'Library/WebKit',
          'Library/Preferences',
          '',
        ]
      : ['.local/share', '.config', '.cache', '']
).map((rel) => path.join(realHome, rel));
function realEntries() {
  return realCandidates.flatMap((base) => {
    if (!fs.existsSync(base)) return [];
    return fs
      .readdirSync(base)
      .filter((name) => /libragent/i.test(name))
      .map((name) => path.join(base, name));
  });
}
const before = new Set(realEntries());

const binary = path.resolve(
  'src-tauri/target/debug',
  isWindows ? 'libragent.exe' : 'libragent',
);
const [command, args] =
  process.platform === 'linux'
    ? [
        'xvfb-run',
        [
          '-a',
          '-f',
          path.join(root, 'Xauthority'),
          '-s',
          '-screen 0 1280x1024x24',
          'dbus-run-session',
          '--',
          binary,
        ],
      ]
    : [binary, []];

const logPath = path.join(out, 'app.log');
const logFd = fs.openSync(logPath, 'w');
const launched = Date.now();
// detached gives Unix its own process group, so the whole tree can be killed.
const child = spawn(command, args, {
  env,
  detached: !isWindows,
  stdio: ['ignore', logFd, logFd],
});
let exited = null;
child.on('error', (error) => (exited = error.message));
child.on('exit', (code, signal) => (exited = `code=${code} signal=${signal}`));

function alive() {
  if (exited !== null) throw new Error(`app exited early: ${exited}`);
}

async function poll(what, attempts, probe) {
  let last = '';
  for (let i = 0; i < attempts; i += 1) {
    alive();
    try {
      const value = await probe();
      if (value) return value;
    } catch (error) {
      last = error.message;
    }
    await sleep(2000);
  }
  throw new Error(`timed out waiting for ${what} ${last}`);
}

async function request(url, init = {}) {
  const response = await fetch(url, {
    ...init,
    signal: AbortSignal.timeout(20_000),
  });
  return { status: response.status, body: await response.text() };
}

function summary(line) {
  console.log(line);
  if (process.env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n`);
  }
}

function killTree() {
  if (!child.pid) return;
  try {
    if (isWindows) {
      if (exited === null) {
        execFileSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
          stdio: 'inherit',
        });
      }
    } else {
      process.kill(-child.pid, 'SIGTERM');
    }
  } catch (error) {
    console.log(`cleanup: ${error.message}`);
  }
}

try {
  const base = await poll('backend health', 120, async () => {
    const record = fs
      .readdirSync(dataDir)
      .find((name) => /^libragent_v2\.dev\.db\.backend\.\d+\.json$/.test(name));
    if (!record) return null;
    const { port } = JSON.parse(
      fs.readFileSync(path.join(dataDir, record), 'utf8'),
    );
    const url = `http://127.0.0.1:${port}`;
    const health = await request(`${url}/api/health`);
    if (JSON.parse(health.body).ready !== true) return null;
    fs.writeFileSync(path.join(out, 'health.json'), health.body);
    return url;
  });
  const headers = {
    'X-LibrAgent-E2E-Control': fs
      .readFileSync(path.join(dataDir, 'e2e_control.cap'), 'utf8')
      .trim(),
    'Content-Type': 'application/json',
  };

  let lastReply = '';
  const count = await poll('UI elements', 60, async () => {
    const reply = await request(`${base}/api/e2e-control/ui/elements`, {
      method: 'POST',
      headers,
      body: '{}',
    });
    lastReply = `HTTP ${reply.status} ${reply.body.slice(0, 500)}`;
    return JSON.parse(reply.body).count || null;
  }).catch((error) => {
    throw new Error(`${error.message}; last reply: ${lastReply}`);
  });
  await sleep(5000);
  alive();

  const shot = await request(`${base}/api/e2e-control/ui/screenshot`, {
    headers,
  });
  fs.writeFileSync(path.join(out, 'screenshot.json'), shot.body);
  console.log(shot.body);
  if (shot.status !== 200) {
    throw new Error(`screenshot returned HTTP ${shot.status}: ${shot.body}`);
  }
  const { path: pngPath, width, height, bytes } = JSON.parse(shot.body);
  fs.copyFileSync(pngPath, path.join(out, 'libragent-ui.png'));
  summary(
    `Ready after ${Math.round((Date.now() - launched) / 1000)}s, ${count} UI elements`,
  );
  summary(`Screenshot: ${JSON.stringify({ width, height, bytes })}`);
} catch (error) {
  console.log(`::error::${error.message}`);
  console.log(
    fs.readFileSync(logPath, 'utf8').split('\n').slice(-100).join('\n'),
  );
  process.exitCode = 1;
} finally {
  const created = realEntries().filter((entry) => !before.has(entry));
  summary(
    `New libragent entries in the runner's real profile: ${created.join(', ') || 'none'}`,
  );
  const isolated = fs
    .readdirSync(root, { recursive: true })
    .filter((entry) => /libragent[^\\/]*$/i.test(entry))
    .filter((entry) => entry.split(/[\\/]/).length <= 5);
  summary(`libragent entries in the isolated root: ${isolated.join(', ')}`);
  killTree();
  fs.closeSync(logFd);
  child.unref();
}
