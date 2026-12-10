// CI only: launch the debug build in an isolated profile, wait for the
// UI, drive it to each screen in .github/ui-snapshot.yaml through
// /api/e2e-control, capture one PNG per screen, then kill only the process tree started here.
// Usage: node <this> <output-dir>
import { execFileSync, spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { parse } from 'yaml';

// Active settings tab. The home route has none.
const PANEL = '[role="tabpanel"][data-state="active"]';

const STEP_KINDS = new Set([
  'goto',
  'waitFor',
  'click',
  'reveal',
  'window',
  'session',
  'panel',
  'input',
]);

function parseWindowSize(value) {
  const match = /^(\d+)x(\d+)$/.exec(String(value).trim());
  if (!match) {
    throw new Error(`invalid window size "${value}"; expected WxH`);
  }
  const width = Number(match[1]);
  const height = Number(match[2]);
  if (width <= 0 || height <= 0) {
    throw new Error(
      `invalid window size "${value}"; width and height must be positive`,
    );
  }
  return { width, height };
}

function validateScreens(screens) {
  if (!Array.isArray(screens) || !screens.length) {
    throw new Error('ui-snapshot.yaml must define a non-empty screens list');
  }
  for (const screen of screens) {
    if (!screen || typeof screen.name !== 'string' || !screen.name.trim()) {
      throw new Error('every screen must have a non-empty name');
    }
    if (!Array.isArray(screen.steps) || !screen.steps.length) {
      throw new Error(
        `screen "${screen.name}" must have a non-empty steps list`,
      );
    }
    let lastKind = null;
    for (const step of screen.steps) {
      if (!step || typeof step !== 'object' || Array.isArray(step)) {
        throw new Error(`screen "${screen.name}" has a non-object step`);
      }
      const entries = Object.entries(step);
      if (entries.length !== 1) {
        throw new Error(
          `screen "${screen.name}" has a step with ${entries.length} keys; expected 1`,
        );
      }
      const [[kind, value]] = entries;
      if (!STEP_KINDS.has(kind)) {
        throw new Error(
          `screen "${screen.name}" has unknown step kind "${kind}"`,
        );
      }
      if (kind === 'window') {
        parseWindowSize(value);
      }
      if (kind === 'input') {
        if (
          !value ||
          typeof value !== 'object' ||
          Array.isArray(value) ||
          typeof value.selector !== 'string' ||
          !value.selector.trim()
        ) {
          throw new Error(
            `screen "${screen.name}" input step requires a selector`,
          );
        }
      }
      lastKind = kind;
    }
    if (lastKind !== 'waitFor') {
      throw new Error(
        `screen "${screen.name}" must end with waitFor (found "${lastKind}")`,
      );
    }
  }
}

// Screens to capture come from .github/ui-snapshot.yaml.
const { screens: SCREENS } = parse(
  fs.readFileSync('.github/ui-snapshot.yaml', 'utf8'),
);
validateScreens(SCREENS);

// Logical pixels. The default 800x600 window cuts off most of a settings
// section; the OS may clamp this to the runner's screen.
const WINDOW_SIZE = { width: 1000, height: 900 };

const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';

if (!process.env.CI || !process.argv[2]) {
  throw new Error('usage (CI only): ci-ui-snapshot.mjs <output-dir>');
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

  async function control(route, body) {
    const reply = await request(`${base}/api/e2e-control/${route}`, {
      method: body ? 'POST' : 'GET',
      headers,
      body: body && JSON.stringify(body),
    });
    if (reply.status !== 200) {
      throw new Error(`${route} returned HTTP ${reply.status}: ${reply.body}`);
    }
    return JSON.parse(reply.body);
  }

  async function api(method, route, body) {
    const reply = await request(`${base}/api/${route}`, {
      method,
      headers: body ? { 'Content-Type': 'application/json' } : undefined,
      body: body && JSON.stringify(body),
    });
    if (reply.status < 200 || reply.status >= 300) {
      throw new Error(
        `${method} /api/${route} returned HTTP ${reply.status}: ${reply.body}`,
      );
    }
    return reply.body ? JSON.parse(reply.body) : null;
  }

  async function elements(selector) {
    return (await control('ui/elements', { selector })).elements;
  }

  const runStep = {
    goto: (route) => control('ui/navigate', { path: route }),
    waitFor: (selector) =>
      poll(`visible ${selector}`, 30, async () =>
        (await elements(selector)).some((element) => element.visible),
      ),
    click: (selector) => control('ui/input', { action: 'click', selector }),
    // ui/input scrolls its target into view before dispatching the action.
    reveal: (selector) => control('ui/input', { action: 'move', selector }),
    window: async (value) => {
      const { width, height } = parseWindowSize(value);
      const reply = await control('window', { width, height });
      if (
        typeof reply.width !== 'number' ||
        typeof reply.height !== 'number' ||
        reply.width < width ||
        reply.height < height
      ) {
        throw new Error(
          `window resize to ${width}x${height} returned ${reply.width}x${reply.height}`,
        );
      }
    },
    session: async (name, screenSessions) => {
      const { assistants } = await api('GET', 'assistants');
      const assistantId = assistants?.[0]?.id;
      if (!assistantId) {
        throw new Error('no assistant returned by GET /api/assistants');
      }
      const created = await api('POST', 'sessions', {
        assistantId,
        name: String(name),
        request: '',
      });
      screenSessions.push(created.id);
      await control('ui/navigate', { sessionId: created.id });
    },
    panel: (name) => control('ui/navigate', { panel: name }),
    input: (spec) => {
      if (
        !spec ||
        typeof spec !== 'object' ||
        Array.isArray(spec) ||
        typeof spec.selector !== 'string' ||
        !spec.selector.trim()
      ) {
        throw new Error('input step requires a selector');
      }
      return control('ui/input', spec);
    },
  };

  await poll('UI elements', 60, async () => (await elements()).length);
  const size = await control('window', WINDOW_SIZE);
  summary(`Window resize reply: ${JSON.stringify(size)}`);
  await sleep(5000);

  const failed = [];
  for (const { name, steps } of SCREENS) {
    const screenSessions = [];
    try {
      await control('window', WINDOW_SIZE);
      // Leaving the page resets component state left by the previous screen.
      await runStep.goto('/agent');
      await poll('home route', 30, async () => !(await elements(PANEL)).length);
      for (const step of steps) {
        const [[kind, value]] = Object.entries(step);
        await runStep[kind](value, screenSessions);
      }
      await sleep(1500);
      const {
        path: pngPath,
        width,
        height,
        bytes,
      } = await control('ui/screenshot');
      fs.copyFileSync(pngPath, path.join(out, `${name}.png`));
      summary(`${name}: captured ${width}x${height}, ${bytes} bytes`);
    } catch (error) {
      alive();
      failed.push(name);
      summary(`${name}: FAILED ${error.message}`);
    } finally {
      if (exited === null) {
        try {
          await runStep.goto('/agent');
        } catch (error) {
          summary(`${name}: cleanup goto /agent failed: ${error.message}`);
        }
        for (const sessionId of screenSessions) {
          try {
            await api('DELETE', `sessions/${encodeURIComponent(sessionId)}`);
          } catch (error) {
            summary(
              `${name}: cleanup delete session ${sessionId} failed: ${error.message}`,
            );
          }
        }
      }
    }
  }
  if (failed.length) {
    throw new Error(`screens not captured: ${failed.join(', ')}`);
  }

  const seenHashes = new Map();
  const duplicates = [];
  for (const { name } of SCREENS) {
    const hash = crypto
      .createHash('sha256')
      .update(fs.readFileSync(path.join(out, `${name}.png`)))
      .digest('hex');
    summary(`${name}: sha256=${hash}`);
    const prev = seenHashes.get(hash);
    if (prev) {
      duplicates.push(`${name} == ${prev} (${hash})`);
    } else {
      seenHashes.set(hash, name);
    }
  }
  if (duplicates.length) {
    throw new Error(`duplicate screenshots: ${duplicates.join(', ')}`);
  }

  summary(`Done after ${Math.round((Date.now() - launched) / 1000)}s`);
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
