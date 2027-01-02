/**
 * @vitest-environment node
 */
// This spec exercises a plain Node helper whose findPageTargets() passes
// AbortSignal.timeout(...) to fetch. Under the global jsdom environment the
// AbortSignal comes from a different realm, and undici on Node 24/25 rejects
// it with "RequestInit: Expected signal ... to be an instance of AbortSignal"
// (#3727). The Node realm keeps fetch and the signal consistent on every
// supported Node version.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import http from 'node:http';
import type { AddressInfo } from 'node:net';

// The helper is plain ESM JavaScript (zero dependencies, node:net only);
// load it dynamically so this TypeScript test does not need module
// declarations for .mjs files (#3470).
type CdpModule = {
  CDP_DEBUG_PORT: number;
  COARSE_POINTER_PROBE: string;
  websocketAccept: (key: string) => string;
  encodeClientFrame: (payload: string) => Buffer;
  decodeServerFrame: (
    buffer: Buffer,
  ) => { fin: boolean; opcode: number; payload: string; rest: Buffer } | null;
  openCdpWebSocket: (
    port: number,
    path: string,
  ) => Promise<{
    send: (object: unknown) => void;
    nextMessage: (timeout?: number) => Promise<string>;
    close: () => void;
  }>;
  setPointerEmulation: (
    port: number,
    coarse: boolean,
    viewport?: { width: number; height: number },
  ) => Promise<{
    coerced: boolean;
    errors: string[];
    diagnostics: unknown;
    // Round 11: the coarse path keeps its CDP sessions open and hands the
    // runner a cleanup handle instead of closing them itself.
    close: () => void;
  }>;
};

// What the fake page reports for MEDIA_DIAGNOSTICS_PROBE: a coerced page
// whose footer reveal class no longer hides the action bar.
const FAKE_DIAGNOSTICS = {
  fine: false,
  coarse: true,
  footerCount: 1,
  footerOpacity: '1',
  barCount: 1,
};

let helper: CdpModule;

// Server-side frame codecs: client frames arrive masked, server frames go
// out unmasked (RFC 6455).
function decodeClientFrame(buffer: Buffer) {
  if (buffer.length < 2) return null;
  const opcode = buffer[0] & 0x0f;
  let length = buffer[1] & 0x7f;
  let offset = 2;
  if (length === 126) {
    if (buffer.length < 4) return null;
    length = buffer.readUInt16BE(2);
    offset = 4;
  } else if (length === 127) {
    if (buffer.length < 10) return null;
    length = Number(buffer.readBigUInt64BE(2));
    offset = 10;
  }
  const mask = buffer.subarray(offset, offset + 4);
  offset += 4;
  if (buffer.length < offset + length) return null;
  const data = Buffer.from(buffer.subarray(offset, offset + length));
  for (let i = 0; i < data.length; i += 1) data[i] ^= mask[i % 4];
  return {
    opcode,
    payload: data.toString('utf8'),
    rest: buffer.subarray(offset + length),
  };
}

function encodeServerFrame(payload: string) {
  const data = Buffer.from(payload, 'utf8');
  let header: Buffer;
  if (data.length < 126) {
    header = Buffer.from([0x81, data.length]);
  } else if (data.length < 65536) {
    header = Buffer.alloc(4);
    header[0] = 0x81;
    header[1] = 126;
    header.writeUInt16BE(data.length, 2);
  } else {
    header = Buffer.alloc(10);
    header[0] = 0x81;
    header[1] = 127;
    header.writeBigUInt64BE(BigInt(data.length), 2);
  }
  return Buffer.concat([header, data]);
}

type FakeCdp = {
  port: number;
  commands: Array<{ method: string; params: Record<string, unknown> }>;
  probeValue: boolean;
  failMethods: Set<string>;
  openSockets: () => number;
  close: () => Promise<void>;
};

async function startFakeCdp(
  options: {
    probeValue?: boolean;
    failMethods?: string[];
  } = {},
): Promise<FakeCdp> {
  const commands: Array<{ method: string; params: Record<string, unknown> }> =
    [];
  const failMethods = new Set(options.failMethods ?? []);
  const server = http.createServer((request, response) => {
    if (request.url === '/json/list') {
      const address = server.address() as AddressInfo;
      response.writeHead(200, { 'content-type': 'application/json' });
      response.end(
        JSON.stringify([
          { type: 'other', webSocketDebuggerUrl: null },
          {
            type: 'page',
            webSocketDebuggerUrl: `ws://127.0.0.1:${address.port}/devtools/page/FAKE`,
          },
        ]),
      );
      return;
    }
    response.writeHead(404);
    response.end();
  });
  const sockets = new Set<import('node:net').Socket>();
  server.on('upgrade', (request, socket) => {
    const key = request.headers['sec-websocket-key'] as string;
    sockets.add(socket);
    // An upgraded HTTP socket tolerates half-open: a client destroy()
    // delivers FIN ('end') without the server socket closing itself, so
    // 'end' — not 'close' — marks the peer gone.
    socket.on('end', () => sockets.delete(socket));
    socket.on('close', () => sockets.delete(socket));
    socket.write(
      'HTTP/1.1 101 Switching Protocols\r\n' +
        'Upgrade: websocket\r\n' +
        'Connection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${helper.websocketAccept(key)}\r\n\r\n`,
    );
    let buffer = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      for (;;) {
        const frame = decodeClientFrame(buffer);
        if (!frame || frame.opcode !== 1) return;
        buffer = frame.rest;
        const message = JSON.parse(frame.payload) as {
          id: number;
          method: string;
          params?: Record<string, unknown>;
        };
        commands.push({ method: message.method, params: message.params ?? {} });
        if (failMethods.has(message.method)) {
          socket.write(
            encodeServerFrame(
              JSON.stringify({
                id: message.id,
                error: { message: `${message.method} is not supported` },
              }),
            ),
          );
          continue;
        }
        const result =
          message.method === 'Runtime.evaluate'
            ? {
                result: {
                  value: String(message.params?.expression ?? '').includes(
                    'message-action-bar',
                  )
                    ? FAKE_DIAGNOSTICS
                    : (options.probeValue ?? true),
                },
              }
            : {};
        socket.write(
          encodeServerFrame(JSON.stringify({ id: message.id, result })),
        );
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address() as AddressInfo;
  return {
    port,
    commands,
    probeValue: options.probeValue ?? true,
    failMethods,
    openSockets: () => sockets.size,
    close: () =>
      new Promise<void>((resolve) => {
        // Upgraded sockets escape server.closeAllConnections() and the
        // fetch keep-alive socket idles, so both must go before close()
        // can finish; otherwise the promise never resolves.
        for (const socket of sockets) socket.destroy();
        sockets.clear();
        server.closeAllConnections();
        server.close(() => resolve());
      }),
  };
}

let fake: FakeCdp;

beforeAll(async () => {
  helper = (await import('../cdp-media-emulation.mjs')) as CdpModule;
});

afterAll(async () => {
  await fake?.close();
});

describe('websocket framing', () => {
  it('masks client frames and stays decodable for large payloads', () => {
    const payload = 'x'.repeat(300);
    const frame = helper.encodeClientFrame(payload);
    // Header: FIN+text, mask bit + 16-bit length.
    expect(frame[0]).toBe(0x81);
    expect(frame[1] & 0x80).toBe(0x80);
    expect(frame[1] & 0x7f).toBe(126);
    const mask = frame.subarray(4, 8);
    const data = Buffer.from(frame.subarray(8));
    for (let i = 0; i < data.length; i += 1) data[i] ^= mask[i % 4];
    expect(data.toString('utf8')).toBe(payload);
  });

  it('parses extended-length server frames and keeps the remainder', () => {
    const payload = 'y'.repeat(200);
    const head = Buffer.from(payload, 'utf8');
    const frame = Buffer.concat([
      Buffer.from([0x81, 126, (head.length >> 8) & 0xff, head.length & 0xff]),
      head,
      Buffer.from('trailing'),
    ]);
    const decoded = helper.decodeServerFrame(frame);
    expect(decoded?.payload).toBe(payload);
    expect(decoded?.rest.toString('utf8')).toBe('trailing');
    expect(helper.decodeServerFrame(Buffer.from([0x81]))).toBeNull();
  });
});

describe('setPointerEmulation', () => {
  it('sends the media and touch commands and reports a satisfied probe', async () => {
    fake = await startFakeCdp({ probeValue: true });
    const { close, ...report } = await helper.setPointerEmulation(
      fake.port,
      true,
    );
    expect(report).toEqual({
      coerced: true,
      errors: [],
      diagnostics: FAKE_DIAGNOSTICS,
    });
    const methods = fake.commands.map((command) => command.method);
    expect(methods).toEqual([
      'Emulation.setEmulatedMedia',
      'Emulation.setTouchEmulationEnabled',
      'Runtime.evaluate',
      'Runtime.evaluate',
    ]);
    expect(fake.commands[0].params.features).toEqual([
      { name: 'pointer', value: 'coarse' },
    ]);
    expect(fake.commands[1].params).toEqual({
      enabled: true,
      maxTouchPoints: 5,
      configuration: 'mobile',
    });
    expect(fake.commands[2].params.expression).toBe(
      helper.COARSE_POINTER_PROBE,
    );
    close();
    await fake.close();
  });

  it('holds the CDP session open after applying and releases it on close', async () => {
    fake = await startFakeCdp({ probeValue: true });
    expect(fake.openSockets()).toBe(0);
    const { close } = await helper.setPointerEmulation(fake.port, true);
    // Round 11: the session must outlive setPointerEmulation's return so
    // Blink keeps the session-scoped emulation overrides through the
    // screenshot capture; closing the handle reverts them.
    expect(fake.openSockets()).toBe(1);
    close();
    const deadline = Date.now() + 2000;
    while (fake.openSockets() > 0 && Date.now() < deadline) {
      await new Promise((resolve) => setTimeout(resolve, 25));
    }
    expect(fake.openSockets()).toBe(0);
  });

  it('reports a failed probe when the webview keeps a fine pointer', async () => {
    fake = await startFakeCdp({ probeValue: false });
    const result = await helper.setPointerEmulation(fake.port, true);
    expect(result.coerced).toBe(false);
    expect(result.errors).toEqual([]);
    result.close();
    await fake.close();
  });

  it('collects command errors without hiding the probe verdict', async () => {
    fake = await startFakeCdp({
      probeValue: true,
      failMethods: ['Emulation.setEmulatedMedia'],
    });
    const result = await helper.setPointerEmulation(fake.port, true);
    expect(result.coerced).toBe(true);
    expect(result.errors).toEqual([
      'Emulation.setEmulatedMedia failed: Emulation.setEmulatedMedia is not supported',
    ]);
    result.close();
    await fake.close();
  });

  it('clears the emulation on reset', async () => {
    fake = await startFakeCdp({ probeValue: false });
    const result = await helper.setPointerEmulation(fake.port, false);
    expect(result.coerced).toBe(false);
    const methods = fake.commands.map((command) => command.method);
    expect(methods).toEqual([
      'Emulation.setEmulatedMedia',
      'Emulation.setTouchEmulationEnabled',
      'Emulation.clearDeviceMetricsOverride',
      'Runtime.evaluate',
      'Runtime.evaluate',
    ]);
    expect(fake.commands[0].params.features).toEqual([]);
    expect(fake.commands[1].params).toEqual({ enabled: false });
    await fake.close();
  });

  it('nudges the device metrics so WebView2 re-evaluates stylesheet media', async () => {
    fake = await startFakeCdp({ probeValue: true });
    const result = await helper.setPointerEmulation(fake.port, true, {
      width: 800,
      height: 600,
    });
    expect(result.coerced).toBe(true);
    const methods = fake.commands.map((command) => command.method);
    expect(methods).toEqual([
      'Emulation.setEmulatedMedia',
      'Emulation.setTouchEmulationEnabled',
      'Emulation.setDeviceMetricsOverride',
      'Runtime.evaluate',
      'Runtime.evaluate',
    ]);
    expect(fake.commands[2].params).toEqual({
      width: 800,
      height: 600,
      deviceScaleFactor: 1,
      mobile: true,
    });
    result.close();
    await fake.close();
  });

  it('fails when the debug port has no page target', async () => {
    const server = http.createServer((request, response) => {
      if (request.url === '/json/list') {
        response.writeHead(200, { 'content-type': 'application/json' });
        response.end(
          JSON.stringify([{ type: 'page', webSocketDebuggerUrl: null }]),
        );
        return;
      }
      response.writeHead(404);
      response.end();
    });
    await new Promise<void>((resolve) =>
      server.listen(0, '127.0.0.1', resolve),
    );
    const { port } = server.address() as AddressInfo;
    await expect(helper.setPointerEmulation(port, true)).rejects.toThrow(
      'no page target',
    );
    server.closeAllConnections();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  });
});

// The port constant must stay a plain number for the env var template.
it('exposes the fixed CDP debug port', () => {
  expect(typeof helper.CDP_DEBUG_PORT).toBe('number');
  expect(helper.CDP_DEBUG_PORT).toBeGreaterThan(0);
});

// Guard: the probe expression is the same one the runner logs, so a drift
// here fails this suite instead of silently changing CI semantics.
it('probes pointer:coarse and the fine-pointer conjunction', () => {
  expect(helper.COARSE_POINTER_PROBE).toContain(
    "matchMedia('(pointer: coarse)'",
  );
  expect(helper.COARSE_POINTER_PROBE).toContain(
    "matchMedia('(hover: hover) and (pointer: fine)')",
  );
});
