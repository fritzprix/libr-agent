// CI only: launch the debug build in an isolated profile, wait for the
// UI, drive it to each screen in .github/ui-snapshot.yaml through
// /api/e2e-control, capture one PNG per screen, then kill only the process tree started here.
// Session API calls (GET /api/health, GET /api/assistants, POST /api/sessions, …)
// send Authorization: Bearer from the isolated profile's session_api_key
// (#3786 / #3795). /api/e2e-control stays on X-LibrAgent-E2E-Control.
// A local OpenAI-compatible mock LLM server (scripts/ci-mock-llm-server.mjs,
// #3426) runs alongside the app: screens script LLM answers with `llm:` steps
// and trigger turns with `send:` steps, so LLM failure and tool-call UI can be
// captured without an API key or any external network call.
// Step vocabulary additions (#3589):
// - `waitGone: '<selector>'` waits for a selector to have no visible element;
//   allowed anywhere `waitFor` is and may terminate a screen, so "the thing
//   goes away" acceptance criteria are capturable as post-action PNGs.
// - `llm: { hold: true }` parks the scripted turn mid-stream (mock server
//   omits the terminating chunks) so the session stays in a guarded status
//   (Busy) deterministically on all OS runners; `release: true`-style
//   `release` steps unpark held turns when a screen must continue past them.
// Step vocabulary addition (#3768):
// - `seedPeers: <count>` or `seedPeers: [{name, platform?, ...}]` inserts
//   paired-device rows through the debug control route `devices/seed` before
//   the screen navigates, so the Devices tab captures its per-device controls
//   instead of only the empty state. Seeded peers have no addresses and show
//   the offline badge by design.
// Usage: node <this> <output-dir> [--screens name1,name2|all]
//        node <this> --validate-only [--screens name1,name2|all]
//        node <this> --diff-base <git-ref>
import { execFileSync, spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';
import { parse } from 'yaml';
import {
  MOCK_MODEL,
  createMockLlmServer,
  normalizeLlmSpec,
} from './ci-mock-llm-server.mjs';
import {
  CDP_DEBUG_PORT,
  findPageTargets,
  setPointerEmulation,
} from './cdp-media-emulation.mjs';
import {
  SESSION_API_KEY_FILE,
  readSessionApiKeyFromDir,
  sessionApiHeaders,
} from './session-api-key.mjs';
import {
  STARTUP_GATE_SELECTORS,
  visibleStartupGateTestId,
} from './ui-snapshot-startup-gate.mjs';

// Active settings tab. The home route has none.
const PANEL = '[role="tabpanel"][data-state="active"]';

const STEP_KINDS = new Set([
  'goto',
  'waitFor',
  'waitGone',
  'click',
  'reveal',
  'window',
  'session',
  'schedule',
  'panel',
  'input',
  'llm',
  'send',
  'emulate',
  'release',
  'drag',
  'dragEnd',
  'seedPeers',
  'state',
  'fail',
  'respond',
  'invokeDelay',
  'reload',
]);

// Default platform label per runner OS for seeded peers (#3768).
const SEED_PLATFORM_BY_OS = {
  win32: 'windows',
  darwin: 'macos',
  linux: 'linux',
};

// Fills the defaults the `devices/seed` route documents (#3768): the count
// form becomes numbered peers, and every peer gets the runner's platform
// label plus the route's default permission values.
function normalizeSeedPeers(value) {
  const peers =
    typeof value === 'number'
      ? Array.from({ length: value }, (_, index) => ({
          name: `CI Peer ${index + 1}`,
        }))
      : value;
  return peers.map((peer) => ({
    name: peer.name,
    platform: peer.platform || SEED_PLATFORM_BY_OS[process.platform] || 'linux',
    allowRemoteDelegation: peer.allowRemoteDelegation ?? true,
    maxExecutionMode: peer.maxExecutionMode ?? 'normal',
    ...(peer.workspaceRoot === undefined
      ? {}
      : { workspaceRoot: peer.workspaceRoot }),
  }));
}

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
  const seenNames = new Set();
  for (const screen of screens) {
    if (!screen || typeof screen.name !== 'string' || !screen.name.trim()) {
      throw new Error('every screen must have a non-empty name');
    }
    if (seenNames.has(screen.name)) {
      throw new Error(`duplicate screen name "${screen.name}"`);
    }
    seenNames.add(screen.name);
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
      if (kind === 'llm') {
        try {
          normalizeLlmSpec(value);
        } catch (error) {
          throw new Error(`screen "${screen.name}" llm step: ${error.message}`);
        }
      }
      if (kind === 'send') {
        if (typeof value === 'string') {
          if (!value.trim()) {
            throw new Error(`screen "${screen.name}" send step requires text`);
          }
        } else {
          // Object form (#3849): `text` (may be empty) and/or a non-empty
          // `attachments` array, so attachment-only and empty-prompt
          // pending-queue items are capturable.
          const hasText = typeof value?.text === 'string';
          // #3850 S1.1: reject a non-array `attachments` here instead of
          // letting the executor below silently drop it.
          if (
            value?.attachments !== undefined &&
            !Array.isArray(value.attachments)
          ) {
            throw new Error(
              `screen "${screen.name}" send step attachments must be an array`,
            );
          }
          const hasAttachments =
            Array.isArray(value?.attachments) && value.attachments.length > 0;
          if (!hasText && !hasAttachments) {
            throw new Error(
              `screen "${screen.name}" send step requires text or a non-empty attachments array`,
            );
          }
        }
      }
      if (kind === 'emulate' && value !== 'coarse-pointer') {
        throw new Error(
          `screen "${screen.name}" emulate step supports only "coarse-pointer" (found ${JSON.stringify(value)})`,
        );
      }
      if (kind === 'waitGone') {
        if (typeof value !== 'string' || !value.trim()) {
          throw new Error(
            `screen "${screen.name}" waitGone step requires a selector`,
          );
        }
      }
      if (kind === 'drag') {
        if (
          !value ||
          typeof value !== 'object' ||
          Array.isArray(value) ||
          !Array.isArray(value.paths) ||
          !value.paths.length ||
          !value.paths.every((path) => typeof path === 'string' && path.trim())
        ) {
          throw new Error(
            `screen "${screen.name}" drag step requires a non-empty paths array`,
          );
        }
        const hasX = value.x !== undefined;
        const hasY = value.y !== undefined;
        if (
          hasX !== hasY ||
          (hasX && (typeof value.x !== 'number' || typeof value.y !== 'number'))
        ) {
          throw new Error(
            `screen "${screen.name}" drag step x and y must be numbers provided together (omitted = element center)`,
          );
        }
      }
      if (kind === 'fail') {
        const command = typeof value === 'string' ? value : value?.command;
        if (typeof command !== 'string' || !command.trim()) {
          throw new Error(
            `screen "${screen.name}" fail step requires a command name`,
          );
        }
        if (
          value &&
          typeof value === 'object' &&
          value.times !== undefined &&
          (!Number.isInteger(value.times) || value.times < 1)
        ) {
          throw new Error(
            `screen "${screen.name}" fail step times must be a positive integer`,
          );
        }
      }
      if (kind === 'respond') {
        const command = value?.command;
        if (typeof command !== 'string' || !command.trim()) {
          throw new Error(
            `screen "${screen.name}" respond step requires a command name`,
          );
        }
        if (value.response === undefined) {
          throw new Error(
            `screen "${screen.name}" respond step requires a response payload`,
          );
        }
      }
      if (kind === 'reload' && value !== true) {
        throw new Error(
          `screen "${screen.name}" reload step takes no value (write "reload: true")`,
        );
      }
      if (kind === 'seedPeers') {
        // #3768: a count (1-8) or a list of peers that each carry a
        // non-empty name; the seed route re-checks the values.
        const count =
          typeof value === 'number'
            ? value
            : Array.isArray(value)
              ? value.length
              : Number.NaN;
        if (!Number.isInteger(count) || count < 1 || count > 8) {
          throw new Error(
            `screen "${screen.name}" seedPeers step requires a count or a 1-8 peer list (found ${JSON.stringify(value)})`,
          );
        }
        if (Array.isArray(value)) {
          for (const peer of value) {
            if (
              !peer ||
              typeof peer !== 'object' ||
              Array.isArray(peer) ||
              typeof peer.name !== 'string' ||
              !peer.name.trim()
            ) {
              throw new Error(
                `screen "${screen.name}" seedPeers step requires every peer to have a non-empty name`,
              );
            }
          }
        }
      }
      lastKind = kind;
    }
    if (lastKind !== 'waitFor' && lastKind !== 'waitGone') {
      throw new Error(
        `screen "${screen.name}" must end with waitFor or waitGone (found "${lastKind}")`,
      );
    }
  }
}

function parseCliArgs(argv) {
  let outDir = null;
  let screensArg = null;
  let validateOnly = false;
  let diffBase = null;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--validate-only') {
      validateOnly = true;
    } else if (arg === '--screens') {
      screensArg = argv[++i] ?? '';
    } else if (arg.startsWith('--screens=')) {
      screensArg = arg.slice('--screens='.length);
    } else if (arg === '--diff-base') {
      diffBase = argv[++i] ?? '';
    } else if (arg.startsWith('--diff-base=')) {
      diffBase = arg.slice('--diff-base='.length);
    } else if (arg.startsWith('-')) {
      throw new Error(`unknown option: ${arg}`);
    } else if (!outDir) {
      outDir = arg;
    } else {
      throw new Error(`unexpected argument: ${arg}`);
    }
  }
  return { outDir, screensArg, validateOnly, diffBase };
}

function selectScreens(allScreens, rawFilter) {
  const trimmed = (rawFilter ?? '').trim();
  if (!trimmed || trimmed.toLowerCase() === 'all') return allScreens;
  const requested = Array.from(
    new Set(
      trimmed
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean),
    ),
  );
  if (!requested.length) return allScreens;
  const byName = new Map(allScreens.map((s) => [s.name, s]));
  const unknown = requested.filter((name) => !byName.has(name));
  if (unknown.length) {
    throw new Error(
      `unknown screen name(s): ${unknown.join(', ')} (not found in .github/ui-snapshot.yaml)`,
    );
  }
  return requested.map((name) => byName.get(name));
}

function changedScreensSince(baseRef, currentScreens) {
  let previousScreens = [];
  try {
    const prevRaw = execFileSync(
      'git',
      ['show', `${baseRef}:.github/ui-snapshot.yaml`],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] },
    );
    const parsed = parse(prevRaw);
    if (Array.isArray(parsed?.screens)) {
      previousScreens = parsed.screens;
    }
  } catch {
    // Base ref did not have ui-snapshot.yaml; every current screen is new.
  }
  const prevByName = new Map(
    previousScreens.map((s) => [s.name, JSON.stringify(s)]),
  );
  return currentScreens
    .filter((s) => prevByName.get(s.name) !== JSON.stringify(s))
    .map((s) => s.name);
}

// Screens to capture come from .github/ui-snapshot.yaml.
const { screens: ALL_SCREENS } = parse(
  fs.readFileSync('.github/ui-snapshot.yaml', 'utf8'),
);
validateScreens(ALL_SCREENS);

const cli = parseCliArgs(process.argv.slice(2));
if (cli.diffBase) {
  console.log(changedScreensSince(cli.diffBase, ALL_SCREENS).join(','));
  process.exit(0);
}

const SCREENS = selectScreens(
  ALL_SCREENS,
  cli.screensArg ?? process.env.UI_SNAPSHOT_SCREENS ?? '',
);
if (cli.validateOnly) {
  console.log(
    `Validated ${ALL_SCREENS.length} screen(s); selected ${SCREENS.length}: ${SCREENS.map((s) => s.name).join(', ')}`,
  );
  process.exit(0);
}

// Logical pixels. The default 800x600 window cuts off most of a settings
// section; the OS may clamp this to the runner's screen.
const WINDOW_SIZE = { width: 1000, height: 900 };

// #3499: poll attempts for one `waitFor` step. The windows runner
// intermittently needs longer than the old 30-attempt budget (~60-75 s)
// for transient UI states — all four recorded occurrences (#3473, #3484,
// #3488 x2, all `Snapshot (windows-latest)`) passed on a full-job rerun,
// so the timeout is a runner timing flake, not a product regression.
// #3798 round: the same flake bit the reload step — the windows WebView2
// reload+boot took ~97 s (the app.log periodic-probe gap 17:10:22 →
// 17:12:06) while the 45-attempt budget expired at ~94 s, missing the
// toast by ~3 s. 75 attempts ≈ 155-185 s: ~1.6x headroom over the
// observed 97 s boot while keeping a truly failing waitFor's cost
// bounded (the workflow step limit and its comment carry the worst-case
// numbers). Widening the poll instead of
// wrapping it in a retry loop keeps the wait in one place: `poll` only
// queries element visibility — no side effects — and rethrows an exited
// app at once, so more attempts are safe where click/input/llm/send are
// not.
const WAIT_FOR_POLL_ATTEMPTS = 75;

// #3471: absolute path of the stdio MCP mock the seed registers below.
const mockMcpServerPath = fileURLToPath(
  new URL('./ci-mock-mcp-server.mjs', import.meta.url),
);

const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';

if (!process.env.CI || !cli.outDir) {
  throw new Error(
    'usage (CI only): ci-ui-snapshot.mjs <output-dir> [--screens name1,name2|all]',
  );
}
const out = path.resolve(cli.outDir);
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

// #3426: start the mock LLM server before the app so the provider base URL
// can point here. Screens script responses with `llm:` steps; unscripted
// calls get a default text answer, so no screen ever needs a real API key.
const mock = createMockLlmServer();
const mockBaseUrl = await mock.start();
console.log(`Mock LLM server: ${mockBaseUrl}`);

const env = {
  ...process.env,
  LIBRAGENT_DATA_DIR: dir('libragent'),
  LIBRAGENT_E2E_CONTROL: '1',
  LIBRAGENT_E2E_MOCK_KEYCHAIN: 'succeed',
  // Seed the app's LLM settings from the env (lifecycle/llm_env_seed.rs):
  // provider openai + base URL = the local mock, dummy API key. Loopback
  // hosts also make the Rust executor skip its own retries (llm-client
  // client.rs is_self_hosted), so a scripted error fails the turn once.
  LIBRAGENT_LLM_PROVIDER: 'openai',
  LIBRAGENT_LLM_MODEL: MOCK_MODEL,
  LIBRAGENT_LLM_API_KEY: 'ci-mock-key',
  LIBRAGENT_LLM_BASE_URL: mockBaseUrl,
  // #3471: seed one external MCP server (the stdio mock) and bind it to
  // App Wizard. Snapshot screens that need external tools pass
  // `session: { name, assistant: 'App Wizard' }`; others keep assistants[0]
  // (Master Mind under --no-bundle) so captures stay visually distinct.
  // The app registers + binds through mcp_env_seed.rs after assistants exist.
  LIBRAGENT_MCP_SEED_JSON: JSON.stringify([
    {
      name: 'ci-mock-mcp',
      assistant: 'App Wizard',
      config: {
        transport: {
          type: 'stdio',
          command: process.execPath,
          args: [mockMcpServerPath],
          env: {},
        },
      },
    },
  ]),
};
if (isWindows) {
  env.USERPROFILE = dir('profile');
  env.APPDATA = dir('profile', 'AppData', 'Roaming');
  env.LOCALAPPDATA = dir('profile', 'AppData', 'Local');
  // #3470: the WebView2 DevTools protocol port is opened only for CI
  // snapshot builds by the `--config` overlay .github/cdp-port-overlay.json
  // merged into the window config at build time (fixed loopback port; the
  // runner reads the same port back via CDP_DEBUG_PORT). Not set through
  // WEBVIEW2_ADDITIONAL_BROWSER_ARGS: wry 0.55.0 always overwrites that env
  // with the args built from the window config (wry
  // src/webview2/mod.rs:294-327), so the env was silently ignored.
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
  // #3365 G1.1: headless Xvfb gives no compositor frame clock, and
  // WebKitGTK's DMABUF/compositing path can leave transform/opacity
  // animations frozen on their first frame: the mobile sheet stayed
  // translated off-screen (and its overlay at opacity 0) while the DOM
  // reported it open, so the capture showed a bare page. Render through
  // the non-DMABUF, non-composited path so animated layers tick.
  env.WEBKIT_DISABLE_DMABUF_RENDERER = '1';
  env.WEBKIT_DISABLE_COMPOSITING_MODE = '1';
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

// #3470 round 11: cleanup handle for the CDP sessions the `emulate:` step
// keeps open. Emulation overrides are session-scoped — closing the session
// reverts them — so the runner holds them until the next screen's reset or
// this shutdown path. An open socket would also keep the runner's event loop
// alive after the screens are done.
let emulationClose = null;

try {
  const { url: base, apiKey } = await poll('backend health', 120, async () => {
    const record = fs
      .readdirSync(dataDir)
      .find((name) => /^libragent_v2\.dev\.db\.backend\.\d+\.json$/.test(name));
    if (!record) return null;
    const { port } = JSON.parse(
      fs.readFileSync(path.join(dataDir, record), 'utf8'),
    );
    const url = `http://127.0.0.1:${port}`;
    const apiKey = readSessionApiKeyFromDir(dataDir);
    if (!apiKey) {
      throw new Error(`missing or invalid ${SESSION_API_KEY_FILE}`);
    }
    const health = await request(`${url}/api/health`, {
      headers: sessionApiHeaders(apiKey),
    });
    if (health.status !== 200) {
      throw new Error(`GET /api/health HTTP ${health.status}`);
    }
    if (JSON.parse(health.body).ready !== true) return null;
    fs.writeFileSync(path.join(out, 'health.json'), health.body);
    return { url, apiKey };
  });
  const headers = {
    'X-LibrAgent-E2E-Control': fs
      .readFileSync(path.join(dataDir, 'e2e_control.cap'), 'utf8')
      .trim(),
    'Content-Type': 'application/json',
  };

  async function control(route, body, method) {
    const reply = await request(`${base}/api/e2e-control/${route}`, {
      method: method || (body ? 'POST' : 'GET'),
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
      headers: sessionApiHeaders(
        apiKey,
        body ? { 'Content-Type': 'application/json' } : {},
      ),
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
    return await control('ui/elements', { selector });
  }

  const runStep = {
    goto: (route) => control('ui/navigate', { path: route }),
    waitFor: (selector) =>
      poll(`visible ${selector}`, WAIT_FOR_POLL_ATTEMPTS, async () =>
        (await elements(selector)).elements.some((element) => element.visible),
      ).catch(async (error) => {
        // #3825: on timeout, dump the testids present with their visibility
        // so the job log distinguishes "never rendered" from "rendered
        // hidden" without a local repro.
        try {
          const all = await elements('[data-testid]');
          const present = all.elements
            .map((e) => `${e.testId || '(no id)'}${e.visible ? '' : ':hidden'}`)
            .join(', ');
          summary(`waitFor diag ${selector}: ${present || '(none)'}`);
        } catch {
          /* best effort */
        }
        throw error;
      }),
    // #3589: absence assertion — the inverse of waitFor with the same poll
    // budget, so a screen can end on "the element is gone" (post-action PNG).
    waitGone: (selector) =>
      poll(
        `gone ${selector}`,
        WAIT_FOR_POLL_ATTEMPTS,
        async () =>
          !(await elements(selector)).elements.some(
            (element) => element.visible,
          ),
      ),
    // #3589: unpark mock-LLM `hold: true` turns so later steps observe the
    // released state. Screens that keep the hold for capture omit it.
    release: () => {
      mock.release();
    },
    // #3768: seed paired-device rows through the debug control route so the
    // Devices tab renders its per-device controls; seeded peers have no
    // addresses and show the offline badge by design.
    seedPeers: (value) =>
      control('devices/seed', { peers: normalizeSeedPeers(value) }),
    // #3601: pin or restore the session status + runtime state through the
    // debug e2e plane, so a screen can capture a transient lifecycle state
    // (the blocking loader's failed state) deterministically.
    state: async (spec, screenSessions) => {
      const sessionId = screenSessions[screenSessions.length - 1];
      if (!sessionId) {
        throw new Error(
          'state step requires a session step before it on the same screen',
        );
      }
      const ref = `sessions/${encodeURIComponent(sessionId)}/state/`;
      if (spec && spec.release) {
        await control(`${ref}release`, {});
        return;
      }
      if (!spec || !spec.hold || typeof spec.hold !== 'object') {
        throw new Error('state step requires a hold object or release: true');
      }
      await control(`${ref}hold`, spec.hold);
    },
    click: (selector) => control('ui/input', { action: 'click', selector }),
    // ui/input scrolls its target into view before dispatching the action.
    reveal: (selector) => control('ui/input', { action: 'move', selector }),
    // #3604: arm the next N rejects of a named backend invoke so the send
    // step's failure toast can be captured; `times` defaults to one.
    fail: (value) => {
      const command = typeof value === 'string' ? value : value?.command;
      if (typeof command !== 'string' || !command.trim()) {
        throw new Error('fail step requires a command name');
      }
      const times =
        value && typeof value === 'object' ? value.times : undefined;
      return control('fail-invoke', {
        command: command.trim(),
        ...(times === undefined ? {} : { times }),
      });
    },
    // #3798: arm a canned result for a named backend invoke so a mount-time
    // toast (which fires before any step can arm anything) can be captured
    // after the following `reload:` step re-mounts the app.
    respond: (value) => {
      const command = value?.command;
      if (typeof command !== 'string' || !command.trim()) {
        throw new Error('respond step requires a command name');
      }
      if (value.response === undefined) {
        throw new Error('respond step requires a response payload');
      }
      return control('respond-invoke', {
        command: command.trim(),
        response: value.response,
      });
    },
    // #3825: hold the next N invokes of a named command pending for `ms`
    // milliseconds so an in-flight window (the session hydration overlay)
    // can be captured; safeInvoke waits before the real invoke.
    invokeDelay: (value) => {
      const command = value?.command;
      const ms = value?.ms;
      if (typeof command !== 'string' || !command.trim()) {
        throw new Error('invokeDelay step requires a command name');
      }
      if (typeof ms !== 'number' || !(ms > 0)) {
        throw new Error('invokeDelay step requires a positive ms');
      }
      const times = value.times;
      return control('invoke-delay', {
        command: command.trim(),
        ms: Math.round(ms),
        ...(times === undefined ? {} : { times }),
      });
    },
    // #3798: reload the webview page so the mount-time invokes re-fire and
    // consume the armed response; the following waitFor polls through the
    // reload. The `{}` body makes control() use POST — the route is
    // post-only like the other ui action routes.
    reload: () => control('ui/reload', {}),
    window: async (value) => {
      const { width, height } = parseWindowSize(value);
      const reply = await control('window', { width, height });
      lastWindowWidth = reply.width;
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
    session: async (value, screenSessions) => {
      const { assistants } = await api('GET', 'assistants');
      // String form: `session: demo` → assistants[0].
      // Object form: `session: { name: 'mcp-demo', assistant: 'App Wizard' }`
      // picks that assistant by name (CI MCP seed binds App Wizard).
      const name =
        typeof value === 'string'
          ? value
          : value && typeof value === 'object'
            ? value.name
            : undefined;
      const wantedAssistant =
        value &&
        typeof value === 'object' &&
        typeof value.assistant === 'string'
          ? value.assistant.trim()
          : '';
      if (!name || !String(name).trim()) {
        throw new Error('session step requires a name');
      }
      let assistantId = assistants?.[0]?.id;
      if (wantedAssistant) {
        const match = assistants?.find((a) => a.name === wantedAssistant);
        if (!match?.id) {
          throw new Error(
            `session step: assistant '${wantedAssistant}' not found in GET /api/assistants`,
          );
        }
        assistantId = match.id;
      }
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
    // #3372: bind a GLOBAL scheduled task to this screen's last session so the
    // History card shows its scheduled-session marker. The task's cron is
    // next January 1, so it never runs during the capture; the screen's
    // finally block deletes it again.
    schedule: async (name, screenSessions, screenTasks) => {
      const sessionId = screenSessions[screenSessions.length - 1];
      if (!sessionId) {
        throw new Error(
          'schedule step requires a session step before it on the same screen',
        );
      }
      const { assistants } = await api('GET', 'assistants');
      const assistantId = assistants?.[0]?.id;
      if (!assistantId) {
        throw new Error('no assistant returned by GET /api/assistants');
      }
      const created = await control('scheduled-tasks', {
        sessionId,
        assistantId,
        name: String(name),
      });
      screenTasks.push(created.id);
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
    // #3426: queue the next mock LLM response(s) for this screen. The server
    // consumes one entry per chat/completions call, so script with `llm:`
    // before the `send:` step that triggers the turn.
    llm: (spec) => mock.queue(spec),
    // #3426: post a user message to this screen's last session, which starts
    // an agent turn against the mock server. The POST resolves once the
    // backend has accepted the message; the screen's following `waitFor:`
    // then polls the DOM for the turn's first stable element, which also
    // covers an early turn failure — the timeout names the missing element.
    send: async (value, screenSessions) => {
      const sessionId = screenSessions[screenSessions.length - 1];
      if (!sessionId) {
        throw new Error(
          'send step requires a session step before it on the same screen',
        );
      }
      const text = typeof value === 'string' ? value : value?.text;
      const attachments =
        typeof value === 'object' && value !== null
          ? value.attachments
          : undefined;
      const body = { content: typeof text === 'string' ? text : '' };
      if (Array.isArray(attachments) && attachments.length > 0) {
        body.attachments = attachments;
      }
      await api(
        'POST',
        `sessions/${encodeURIComponent(sessionId)}/messages`,
        body,
      );
    },
    // #3470: force coarse-pointer media evaluation so hover-gated UI
    // (@media(hover:hover)_and_(pointer:fine), AgentMessageBubble.tsx:345)
    // renders its always-visible touch state. Windows WebView2 only: the CDP
    // port comes from the window's `additionalBrowserArgs` in
    // src-tauri/tauri.conf.json; WKWebView and WebKitGTK expose no remote
    // debugging channel, so elsewhere the step records the limit and leaves
    // the screen in its fine-pointer state instead of failing the run.
    emulate: async (value) => {
      if (!isWindows) {
        summary(
          `emulate: UI evidence: not producible on ${process.platform} — no remote media-emulation channel (WKWebView/WebKitGTK); scripts/cdp-media-emulation.mjs talks to the WebView2 CDP port only`,
        );
        return;
      }
      // Per the round-1 verdict on #3473, a Windows failure records the
      // limit in the run summary and keeps the capture instead of failing
      // the whole job. Since the port moved into the window config
      // (`additionalBrowserArgs`), Windows is expected to apply the
      // emulation; this fallback only fires on regressions.
      let reply = null;
      let failure = '';
      try {
        // Drop a session held by an earlier emulate screen before applying
        // fresh overrides so no stale session-scoped state lingers.
        emulationClose?.();
        emulationClose = null;
        reply = await setPointerEmulation(CDP_DEBUG_PORT, true, WINDOW_SIZE);
        // Hold the sessions open past this step: Blink reverts the
        // session-scoped overrides the moment the WebSocket closes (round
        // 11), and the screenshot capture happens after this step returns.
        emulationClose = reply?.close ?? null;
      } catch (error) {
        failure = error.message;
      }
      // Diagnostics: which page targets the DevTools port reported, so a
      // probe that disagrees with the rendered pixels can be traced.
      let targetList = '(unknown)';
      try {
        const pages = await findPageTargets(CDP_DEBUG_PORT);
        targetList = pages.map((page) => page.url ?? page.id ?? '?').join(', ');
      } catch {
        // enumeration failure is already visible in the reply/errors below
      }
      summary(`emulate: page targets: ${targetList}`);
      summary(
        `emulate: dom diagnostics: ${JSON.stringify(reply?.diagnostics ?? null)}`,
      );
      if (!reply || !reply.coerced) {
        const detail =
          failure || reply?.errors.join('; ') || 'probe reported fine pointer';
        summary(
          `emulate: UI evidence: coarse-pointer NOT applied on win32 — WebView2 CDP port ${CDP_DEBUG_PORT} did not accept the emulation (${detail}); see scripts/cdp-media-emulation.mjs:236-288`,
        );
        return;
      }
      summary(
        `emulate: coarse-pointer active (warnings: ${reply.errors.join('; ') || 'none'})`,
      );
    },
    // #3605: synthesize a Tauri drag into the webview. DnDContext receives
    // drag state only from the OS via webview.onDragDropEvent, so DOM
    // DragEvents cannot reach the composer drop hints; this step emits the
    // matching per-kind `tauri://drag-*` runtime events through the
    // ui/drag-drop route —
    // `enter` registers the payload paths, `over` triggers the hover state.
    // With x/y omitted the position is the target element center in CSS
    // pixels, the same coordinate space DnDContext's findTarget compares
    // against getBoundingClientRect (src/context/DnDContext.tsx:71-96).
    drag: async (value) => {
      let { x, y } = value;
      if (x === undefined || y === undefined) {
        const target =
          typeof value.target === 'string' && value.target.trim()
            ? value.target
            : '[data-testid="agent-chat-input"]';
        const reply = await elements(target);
        const match = reply.elements.find((element) => element.visible);
        if (!match) {
          throw new Error(`drag: no visible element for "${target}"`);
        }
        x = Math.round(match.rect.x + match.rect.width / 2);
        y = Math.round(match.rect.y + match.rect.height / 2);
      }
      await control('ui/drag-drop', {
        type: 'enter',
        paths: value.paths,
        x,
        y,
      });
      await control('ui/drag-drop', { type: 'over', x, y });
    },
    // #3605: clear the hover state a previous `drag:` step leaves behind
    // (dragState persists until leave/drop). A position-less `leave`
    // broadcasts to every registered drop zone.
    dragEnd: async () => {
      await control('ui/drag-drop', { type: 'leave' });
    },
  };

  // Last window resize width in logical window pixels. Used to convert
  // CSS-pixel element bounds into the viewport containment check in
  // settleOnScreen below.
  let lastWindowWidth = null;

  // #3365 G1.1: `waitFor` resolves as soon as an element has a size, which
  // can precede the open animation's final paint: under headless Xvfb
  // WebKitGTK can freeze composited transform/opacity animations on frame
  // 0, leaving the element off-screen while the DOM reports it visible.
  // Before capture, require the last `waitFor` element to sit horizontally
  // inside the viewport with an unchanged rect, so a frozen animation
  // fails the screen loudly instead of capturing a bare page.
  function lastWaitForSelector(steps) {
    for (const step of [...steps].reverse()) {
      const [[kind, value]] = Object.entries(step);
      if (kind === 'waitFor') return value;
    }
    return null;
  }

  async function settleOnScreen(selector) {
    if (!selector) return;
    const deadline = Date.now() + 8000;
    let previousKey = '';
    let contradicted = false;
    let lastRect = null;
    let lastNote = 'no visible element yet';
    while (Date.now() < deadline) {
      let reply;
      try {
        reply = await elements(selector);
      } catch (error) {
        previousKey = '';
        contradicted = false;
        lastNote = `inspect failed: ${error.message}`;
        await sleep(400);
        continue;
      }
      const match = reply.elements.find((element) => element.visible);
      const viewport =
        lastWindowWidth && reply.scaleFactor > 0
          ? lastWindowWidth / reply.scaleFactor
          : null;
      if (!match) {
        // #3825: a blind poll is "no new evidence", not a reset. The
        // WKWebView bridge can miss a mounted element for the entire
        // settle window after a navigate (runs 52161233871, 52168037577).
        // Only a changed rect or an inspect failure invalidates the key.
        lastNote = previousKey
          ? 'stable element unobserved (bridge blind)'
          : 'no visible element';
      } else {
        const rect = match.rect;
        lastRect = rect;
        const inside =
          viewport === null ||
          (rect.x >= -1 && rect.x + rect.width <= viewport + 1);
        if (!inside) {
          previousKey = '';
          contradicted = false;
          lastNote = `outside viewport (viewport css width ${viewport})`;
        } else {
          const key = [rect.x, rect.y, rect.width, rect.height]
            .map((value) => Math.round(value * 2))
            .join(',');
          if (key === previousKey) return;
          if (previousKey) contradicted = true;
          previousKey = key;
          lastNote = `still moving (rect ${key})`;
        }
      }
      await sleep(400);
    }
    // #3825: a key observed once and never contradicted by a changed rect
    // counts as settled even when the bridge then goes blind for the rest
    // of the window: macOS can match the overlay once and stay blind for
    // the whole settle (run 52168037577). A key that kept changing still
    // fails — the element was moving at the deadline.
    if (previousKey && !contradicted) return;
    // #3825: dump the testids present (with visibility) so a settle failure
    // distinguishes "element unmounted early" from "rendered hidden" from
    // "bridge returned nothing" without a local repro.
    try {
      const all = await elements('[data-testid]');
      const present = all.elements
        .map((e) => `${e.testId || '(no id)'}${e.visible ? '' : ':hidden'}`)
        .join(', ');
      summary(`settle diag ${selector}: ${present || '(none)'}`);
    } catch {
      /* best effort */
    }
    throw new Error(
      `settle timed out for ${selector}: ${lastNote}, last rect ${JSON.stringify(lastRect)}`,
    );
  }

  await poll('UI elements', 60, async () => (await elements()).elements.length);
  const size = await control('window', WINDOW_SIZE);
  lastWindowWidth = size.width;
  summary(`Window resize reply: ${JSON.stringify(size)}`);
  await sleep(5000);

  const failed = [];
  for (const { name, steps } of SCREENS) {
    const screenSessions = [];
    const screenTasks = [];
    try {
      // #3426: a previous screen's leftover script must not leak into this
      // one; each screen queues its own `llm:` entries.
      mock.reset();
      // #3604: drop a reject armed by a previous screen that never reached
      // its send step, so it cannot fail this screen's first invoke.
      try {
        await control('fail-invoke', undefined, 'DELETE');
      } catch (error) {
        summary(`${name}: fail-invoke reset failed: ${error.message}`);
      }
      // #3798: drop a canned response armed by a previous screen likewise,
      // so it cannot answer this screen's first invoke of the command.
      try {
        await control('respond-invoke', undefined, 'DELETE');
      } catch (error) {
        summary(`${name}: respond-invoke reset failed: ${error.message}`);
      }
      // StartupGate treats error/ready as terminal and does not re-pull
      // after respond-invoke DELETE. `goto /agent` cannot unmount it —
      // children never render while the gate holds — so leftover
      // startup-error-gate / startup-progress-gate views strand every
      // later screen. Reload remounts the gate, which then pulls the
      // real ready status (snapshot 17618fd8).
      try {
        const leftover = visibleStartupGateTestId(
          await elements(STARTUP_GATE_SELECTORS.join(', ')),
        );
        if (leftover) {
          summary(
            `${name}: leftover ${leftover} after respond-invoke reset; reloading`,
          );
          await control('ui/reload', {});
          await poll(`startup gate dismissed before ${name}`, 60, async () => {
            const still = visibleStartupGateTestId(
              await elements(STARTUP_GATE_SELECTORS.join(', ')),
            );
            return still ? false : true;
          });
        }
      } catch (error) {
        summary(`${name}: leftover startup-gate reload failed: ${error.message}`);
      }
      // #3851: clear any drag hover state left by a previous screen so
      // partial runs and full runs see the same clean composer state.
      try {
        await control('ui/drag-drop', { type: 'leave' });
      } catch (error) {
        summary(`${name}: drag state reset failed: ${error.message}`);
      }
      // #3825: drop a delay armed by a previous screen likewise, so it cannot
      // hold this screen's first invoke of the command pending.
      try {
        await control('invoke-delay', undefined, 'DELETE');
      } catch (error) {
        summary(`${name}: invoke-delay reset failed: ${error.message}`);
      }
      // #3470: clear coarse-pointer emulation left by a previous screen so
      // only screens that declare `emulate:` capture the touch state.
      // Closing the held CDP sessions reverts the overrides — Emulation.*
      // state is session-scoped and dies with the session (round 11) — so
      // no explicit clear commands are needed here anymore.
      if (
        isWindows &&
        emulationClose !== null &&
        !steps.some((step) => step.emulate !== undefined)
      ) {
        try {
          emulationClose();
        } catch (error) {
          summary(`${name}: pointer emulation reset failed: ${error.message}`);
        }
      }
      emulationClose = null;
      // Keep settleOnScreen's viewport reference in sync with the window
      // this screen starts from: a stale width left by a previous screen's
      // `window:` step would misjudge containment (#3365 review G2.1).
      lastWindowWidth = (await control('window', WINDOW_SIZE)).width;
      // Leaving the page resets component state left by the previous screen.
      await runStep.goto('/agent');
      await poll(
        'home route',
        30,
        async () =>
          !visibleStartupGateTestId(
            await elements(STARTUP_GATE_SELECTORS.join(', ')),
          ) && !(await elements(PANEL)).elements.length,
      );
      for (const step of steps) {
        const [[kind, value]] = Object.entries(step);
        await runStep[kind](value, screenSessions, screenTasks);
      }
      // #3629: a screen ending on `waitGone` captures the frame where the
      // target element is GONE, so the settle probe (which requires the last
      // `waitFor` element to be visible and stable) would always time out
      // with "no visible element" — the busy-gone screen's last `waitFor`
      // is the very selector `waitGone` just removed. Skip settle there;
      // the post-capture sleep below lets the frame paint.
      const lastStepKind = Object.keys(steps[steps.length - 1] ?? {})[0];
      await settleOnScreen(
        lastStepKind === 'waitGone' ? null : lastWaitForSelector(steps),
      );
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
        for (const taskId of screenTasks) {
          try {
            await control(
              `scheduled-tasks/${encodeURIComponent(taskId)}`,
              undefined,
              'DELETE',
            );
          } catch (error) {
            summary(
              `${name}: cleanup delete scheduled task ${taskId} failed: ${error.message}`,
            );
          }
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
        // #3851: if this screen persisted UI settings (theme, locale,
        // context budget, etc.), delete non-seeded keys and reload with
        // localStorage cleared so later screens see the same default state
        // as an isolated `--screens` run.
        try {
          const reset = await control('settings', undefined, 'DELETE');
          if (Array.isArray(reset?.deleted) && reset.deleted.length > 0) {
            summary(
              `${name}: reset persisted settings (${reset.deleted.join(', ')}) and reloading`,
            );
            await control('ui/reload?clearStorage=true', undefined, 'POST');
            await poll(
              'UI elements after settings reset',
              60,
              async () => (await elements()).elements.length,
            );
          }
        } catch (error) {
          summary(`${name}: cleanup settings reset failed: ${error.message}`);
        }
      }
    }
  }
  if (failed.length) {
    throw new Error(`screens not captured: ${failed.join(', ')}`);
  }

  // #3525: the duplicate guard catches a capture that kept the previous
  // screen's state, so it must not reject two screens designed to end in the
  // same visual state. `session-reopen-error` proves the reopened session
  // shows the same guide as the live `chat-error-bubble` (#3399), so when the
  // captures settle identically the PNGs are byte-identical — observed on
  // macOS and Windows at run 49401673246 (head c243ea67) after the base
  // merges made the two states converge. Same-state pairs are logged and
  // skipped; any other screen matching a seen hash is still flagged against
  // the first-seen screen, so the guard keeps its full force everywhere else.
  const SAME_STATE_PAIRS = new Set([
    ['chat-error-bubble', 'session-reopen-error'].sort().join('=='),
    // #3576: the portrait sheet is a radix dialog and the shortcut screen
    // proves Ctrl+Shift+K must NOT close it, so both captures settle on the
    // identical 500x680 sheet-open state by design (run 50184426940).
    [
      'chat-session-shortcut-ignored-behind-dialog',
      'chat-session-side-panel-portrait',
    ]
      .sort()
      .join('=='),
    // #3821 G1.1: the not-found dead end and the generic open-failure dead
    // end render the same SessionFailureEmptyState with the fixed cause
    // string `agent.chat.sessionNotFoundOrFailed` (AgentChatView.tsx:570-574),
    // so their captures are byte-identical by design — observed on macOS at
    // run 52135559018 (head 98d58a165). The ubuntu pass in that run was a
    // recent-sessions sidebar race (the failed screen's session still listed
    // in one capture), not a real difference.
    ['chat-session-not-found', 'chat-session-open-failure-empty-state']
      .sort()
      .join('=='),
  ]);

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
      const pair = [prev, name].sort().join('==');
      if (SAME_STATE_PAIRS.has(pair)) {
        summary(`${name}: same state as ${prev} (intentional)`);
      } else {
        duplicates.push(`${name} == ${prev} (${hash})`);
      }
      // The first-seen screen keeps ownership of the hash so a later match
      // reports against it.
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
  // #3470: release any CDP session the emulate step still holds before the
  // app goes away with it.
  try {
    emulationClose?.();
  } catch (error) {
    console.log(
      `cleanup: CDP emulation session close failed: ${error.message}`,
    );
  }
  killTree();
  // #3426: shut the mock LLM server down with the app; never hang the run.
  try {
    await mock.close();
  } catch (error) {
    console.log(`cleanup: mock LLM server close failed: ${error.message}`);
  }
  fs.closeSync(logFd);
  child.unref();
}
