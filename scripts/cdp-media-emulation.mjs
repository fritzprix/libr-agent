// CI only (#3470): minimal zero-dependency Chrome DevTools Protocol client
// that forces coarse-pointer media evaluation in the snapshot runner's
// WebView2 (Windows). The snapshot build opens the DevTools port through the
// CI-only overlay `.github/cdp-port-overlay.json` (production
// src-tauri/tauri.conf.json keeps the port closed); this module talks
// to that port with plain node:net
// sockets — Node 20 in CI has no global WebSocket, and the runner must stay
// dependency-free. WKWebView (macOS) and WebKitGTK (Linux) expose no remote
// debugging channel, so the runner skips the step there and records the
// limit instead (see .github/ui-snapshot.yaml header).
//
// The hand-rolled framing below exists only because the workflow pins
// Node 20 (.github/workflows/ui-snapshot.yml setup-node), which has no
// global WebSocket; when CI moves to Node 22+ this file can shrink to the
// built-in WebSocket API.
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

// Fixed loopback port for the CI WebView2 DevTools endpoint. Single source
// of truth is the CI-only build overlay `.github/cdp-port-overlay.json`,
// which .github/workflows/ui-snapshot.yml merges into the window config at
// build time; wry builds the WebView2 browser args from the window config
// and ignores WEBVIEW2_ADDITIONAL_BROWSER_ARGS (wry 0.55.0
// src/webview2/mod.rs:294-327), so a duplicated constant here could
// silently drift from what the app actually opens.
export const CDP_DEBUG_PORT = readCdpDebugPort();

function readCdpDebugPort() {
  // Scripts in this repo run from the repository root (see
  // scripts/ci-ui-snapshot.mjs); import.meta.url is not a file: URL under
  // vitest, so cwd is the only resolution that works in both.
  const overlayPath = path.resolve(
    process.cwd(),
    '.github/cdp-port-overlay.json',
  );
  const overlay = JSON.parse(fs.readFileSync(overlayPath, 'utf8'));
  for (const window of overlay.app?.windows ?? []) {
    const match = /--remote-debugging-port=(\d+)/.exec(
      window.additionalBrowserArgs ?? '',
    );
    if (match) return Number(match[1]);
  }
  throw new Error(
    'no --remote-debugging-port in .github/cdp-port-overlay.json windows; the emulate step needs it (#3470)',
  );
}

// Media state the touch-pointer screen must reach: the app gates hover-only
// affordances behind `[@media(hover:hover)_and_(pointer:fine)]`
// (src/features/agent/components/AgentMessageBubble.tsx:345-347), so the
// probe below is the acceptance condition for the emulation.
export const COARSE_POINTER_PROBE =
  "matchMedia('(pointer: coarse)').matches && !matchMedia('(hover: hover) and (pointer: fine)').matches";

// Post-application DOM diagnostics for the run summary: what the page's own
// CSS observes after the emulation — whether the fine-pointer media still
// matches and the opacity of the message footer that the reveal class
// (AgentMessageBubble.tsx / message-layout.ts DOCUMENT_FOOTER_REVEAL_CLASS)
// controls. Runs 49070659043/49072974508 proved the probe alone cannot
// explain the captured pixels, so the runner logs this next to the probe.
export const MEDIA_DIAGNOSTICS_PROBE = `(() => {
  const footers = document.querySelectorAll(
    '[data-testid="message-footer"], [data-testid="message-footer-user"]',
  );
  const footer = footers[0] ?? null;
  return {
    fine: matchMedia('(hover: hover) and (pointer: fine)').matches,
    coarse: matchMedia('(pointer: coarse)').matches,
    footerCount: footers.length,
    footerOpacity: footer ? getComputedStyle(footer).opacity : null,
    barCount: document.querySelectorAll(
      '[data-testid="message-action-bar"]',
    ).length,
  };
})()`;

// Genuine Blink coarse-pointer emulation (#3470/G7.1): emulated media,
// mobile touch configuration and mobile device metrics are the same levers
// DevTools device mode uses to flip `pointer: coarse` in stylesheet media
// queries, so the footer reveal class hides itself through the app's real
// CSS instead of an injected !important rule (round 8 verdict: the
// injected rule faked the capture).

export function websocketAccept(key) {
  return crypto
    .createHash('sha1')
    .update(key + WS_GUID)
    .digest('base64');
}

// One masked client text frame (FIN + opcode 1), RFC 6455 client masking.
export function encodeClientFrame(payload) {
  const data = Buffer.from(payload, 'utf8');
  const mask = crypto.randomBytes(4);
  let header;
  if (data.length < 126) {
    header = Buffer.from([0x81, 0x80 | data.length]);
  } else if (data.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 0x80 | 126;
    header.writeUInt16BE(data.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x81;
    header[1] = 0x80 | 127;
    header.writeBigUInt64BE(BigInt(data.length), 2);
  }
  const masked = Buffer.alloc(data.length);
  for (let i = 0; i < data.length; i += 1) {
    masked[i] = data[i] ^ mask[i % 4];
  }
  return Buffer.concat([header, mask, masked]);
}

// Server frames are unmasked. Returns null while the buffer holds less than
// one whole frame; opcode 1/0 payloads accumulate across fragments.
export function decodeServerFrame(buffer) {
  if (buffer.length < 2) return null;
  const fin = (buffer[0] & 0x80) !== 0;
  const opcode = buffer[0] & 0x0f;
  let length = buffer[1] & 0x7f;
  let offset = 2;
  if (length === 126) {
    if (buffer.length < 4) return null;
    length = buffer.readUInt16BE(2);
    offset = 4;
  } else if (length === 127) {
    if (buffer.length < 10) return null;
    const big = buffer.readBigUInt64BE(2);
    if (big > BigInt(Number.MAX_SAFE_INTEGER)) {
      throw new Error('CDP WebSocket frame too large');
    }
    length = Number(big);
    offset = 10;
  }
  if (buffer.length < offset + length) return null;
  return {
    fin,
    opcode,
    payload: buffer.subarray(offset, offset + length).toString('utf8'),
    rest: buffer.subarray(offset + length),
  };
}

// Connects to the DevTools WebSocket endpoint and completes the handshake.
// Returns { send, nextMessage, close }.
export function openCdpWebSocket(port, requestPath, options = {}) {
  const host = options.host || '127.0.0.1';
  const timeoutMs = options.timeoutMs || 10_000;
  return new Promise((resolve, reject) => {
    const key = crypto.randomBytes(16).toString('base64');
    const socket = net.connect({ host, port }, () => {
      socket.write(
        `GET ${requestPath} HTTP/1.1\r\n` +
          `Host: ${host}:${port}\r\n` +
          'Upgrade: websocket\r\n' +
          'Connection: Upgrade\r\n' +
          `Sec-WebSocket-Key: ${key}\r\n` +
          'Sec-WebSocket-Version: 13\r\n\r\n',
      );
    });
    socket.setTimeout(timeoutMs);
    let handshakeDone = false;
    let buffer = Buffer.alloc(0);
    let fragment = null;
    const messages = [];
    const waiters = [];
    const api = {
      send(object) {
        socket.write(encodeClientFrame(JSON.stringify(object)));
      },
      nextMessage(timeout = 5000) {
        if (messages.length) return Promise.resolve(messages.shift());
        return new Promise((res, rej) => {
          const timer = setTimeout(
            () => rej(new Error('CDP WebSocket message timeout')),
            timeout,
          );
          waiters.push({
            resolve: (value) => {
              clearTimeout(timer);
              res(value);
            },
            reject: (error) => {
              clearTimeout(timer);
              rej(error);
            },
          });
        });
      },
      close() {
        socket.destroy();
      },
    };
    const fail = (error) => {
      const waiter = waiters.shift();
      if (waiter) waiter.reject(error);
      socket.destroy();
      if (!handshakeDone) reject(error);
    };
    socket.on('error', fail);
    socket.on('timeout', () => fail(new Error('CDP WebSocket timeout')));
    socket.on('close', () =>
      fail(new Error('CDP WebSocket closed before done')),
    );
    socket.on('data', (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      if (!handshakeDone) {
        const end = buffer.indexOf('\r\n\r\n');
        if (end === -1) return;
        const head = buffer.subarray(0, end).toString('ascii');
        const accept = /sec-websocket-accept:\s*(\S+)/i.exec(head);
        const status = Number(/^HTTP\/1\.[01] (\d{3})/i.exec(head)?.[1]);
        if (status !== 101 || !accept || accept[1] !== websocketAccept(key)) {
          fail(
            new Error(`bad CDP WebSocket handshake: ${head.split('\r\n')[0]}`),
          );
          return;
        }
        handshakeDone = true;
        buffer = buffer.subarray(end + 4);
        resolve(api);
      }
      for (;;) {
        let frame;
        try {
          frame = decodeServerFrame(buffer);
        } catch (error) {
          fail(error);
          return;
        }
        if (!frame) return;
        buffer = frame.rest;
        if (frame.opcode === 8) {
          fail(new Error('CDP WebSocket closed by server'));
          return;
        }
        if (frame.opcode === 9) continue; // ping: CDP does not need a reply
        if (frame.opcode === 1 || frame.opcode === 0) {
          fragment = (fragment ?? '') + frame.payload;
          if (!frame.fin) continue; // more fragments follow
          const message = fragment;
          fragment = null;
          const waiter = waiters.shift();
          if (waiter) waiter.resolve(message);
          else messages.push(message);
        }
      }
    });
  });
}

// Enumerates the app's page targets from the DevTools HTTP endpoint.
// WebView2 can expose more than one page target; picking only the first one
// (the old behaviour) could emulate a page nobody sees: the probe then
// reports coarse-pointer active while the rendered page stays fine
// (#3473 round 2, run 49070659043). Callers apply to every page target.
export async function findPageTargets(port) {
  const response = await fetch(`http://127.0.0.1:${port}/json/list`, {
    signal: AbortSignal.timeout(5000),
  });
  if (!response.ok) {
    throw new Error(`CDP /json/list returned HTTP ${response.status}`);
  }
  const targets = await response.json();
  const pages = targets.filter(
    (target) => target.type === 'page' && target.webSocketDebuggerUrl,
  );
  if (!pages.length) throw new Error('CDP /json/list has no page target');
  return pages;
}

// Drives one CDP session against a page target: sends a command, waits for
// its matching response. The caller owns close(); each command keeps the
// socket alive for the next.
async function cdpSession(port, target) {
  const socket = await openCdpWebSocket(
    port,
    new URL(target.webSocketDebuggerUrl).pathname,
  );
  let nextId = 0;
  const call = async (method, params) => {
    nextId += 1;
    const id = nextId;
    socket.send({ id, method, params });
    const deadline = Date.now() + 10_000;
    for (;;) {
      if (Date.now() > deadline) {
        throw new Error(`CDP timeout waiting for ${method} reply`);
      }
      const reply = JSON.parse(await socket.nextMessage(2000));
      if (reply.id !== id) continue; // skip events and earlier responses
      if (reply.error) {
        throw new Error(
          `${method} failed: ${reply.error.message ?? JSON.stringify(reply.error)}`,
        );
      }
      return reply.result ?? {};
    }
  };
  return { call, close: () => socket.close() };
}

// Applies (coarse=true) or clears (coarse=false) the touch-pointer media
// state on every page target from /json/list (see findPageTargets). Emulated
// media and touch emulation are both sent because they cover different Blink
// code paths; the probe decides what actually took effect, and `coerced` is
// true when any page target accepted the emulation.
//
// The coarse path KEEPS its CDP sessions open and returns a `close` handle.
// Emulation.* overrides are scoped to the session that set them, and closing
// the WebSocket reverts them — the round-11 verdict on #3473 traced the
// invisible action bar to the old `finally { close(); }` dropping the
// overrides before the runner captured the screenshot. The caller holds the
// handle until the next screen's reset or runner shutdown. The reset path
// (coarse=false) still opens short-lived sessions, sends the explicit
// clears, and closes them itself.
export async function setPointerEmulation(port, coarse, viewport = null) {
  const pages = await findPageTargets(port);
  const errors = [];
  let coerced = false;
  let diagnostics = null;
  const held = [];
  for (const target of pages) {
    let call;
    let close;
    try {
      ({ call, close } = await cdpSession(port, target));
    } catch (error) {
      // One unreachable page target must not sink the emulation for the
      // others; `coerced` only needs any one target to accept it.
      errors.push(`cdp session: ${error.message}`);
      continue;
    }
    const bestEffort = async (method, params) => {
      try {
        await call(method, params);
      } catch (error) {
        errors.push(error.message);
      }
    };
    try {
      if (coarse) {
        await bestEffort('Emulation.setEmulatedMedia', {
          features: [{ name: 'pointer', value: 'coarse' }],
        });
        await bestEffort('Emulation.setTouchEmulationEnabled', {
          enabled: true,
          maxTouchPoints: 5,
          configuration: 'mobile',
        });
        // WebView2 re-evaluates stylesheet media queries against the device
        // characteristics unless the viewport is re-laid-out as mobile: run
        // 49076842696 showed matchMedia reporting coarse while the footer's
        // computed opacity stayed 0. Re-setting the device metrics at the
        // real window size with mobile: true forces the style recalc against
        // the overridden environment; mobile is the flag DevTools device
        // mode pairs with touch emulation to flip pointer media queries.
        if (viewport) {
          await bestEffort('Emulation.setDeviceMetricsOverride', {
            width: viewport.width,
            height: viewport.height,
            deviceScaleFactor: 1,
            mobile: true,
          });
        }
      } else {
        await bestEffort('Emulation.setEmulatedMedia', { features: [] });
        await bestEffort('Emulation.setTouchEmulationEnabled', {
          enabled: false,
        });
        // Drop the metrics nudge so later screens render at their real
        // window size again.
        await bestEffort('Emulation.clearDeviceMetricsOverride', {});
      }
      try {
        const probe = await call('Runtime.evaluate', {
          expression: COARSE_POINTER_PROBE,
          returnByValue: true,
        });
        if (probe.result?.value === true) coerced = true;
      } catch (error) {
        errors.push(`probe: ${error.message}`);
      }
      try {
        // The footer reveal uses `transition-opacity`: an immediate read
        // after the emulation still reports the outgoing opacity (run
        // 49082934526 logged 0 while the captured PNG, taken after settle,
        // showed the bar). Wait out the transition first.
        await new Promise((resolve) => setTimeout(resolve, 400));
        const diag = await call('Runtime.evaluate', {
          expression: MEDIA_DIAGNOSTICS_PROBE,
          returnByValue: true,
        });
        if (diagnostics === null) diagnostics = diag.result?.value ?? null;
      } catch (error) {
        errors.push(`diagnostics: ${error.message}`);
      }
    } finally {
      // Keep coarse-path sessions alive for the caller's cleanup handle;
      // the reset path closes its own session right away.
      if (coarse) held.push(close);
      else close();
    }
  }
  return {
    coerced,
    errors,
    diagnostics,
    // Cleanup handle: closes the held sessions. Closing reverts the
    // session-scoped Emulation.* overrides (round 11), which is exactly the
    // reset the runner needs at the next screen start or at shutdown.
    close() {
      for (const release of held.splice(0)) {
        try {
          release();
        } catch {
          // Already gone; closing twice is not an error.
        }
      }
    },
  };
}
