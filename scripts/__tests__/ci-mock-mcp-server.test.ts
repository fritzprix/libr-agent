import { describe, expect, it } from 'vitest';
import { spawn } from 'node:child_process';
import path from 'node:path';

// The mock is plain ESM JavaScript (zero dependencies, node:readline only);
// this test drives the real script over stdio so it exercises the path the
// app's MCP client uses. Vitest resolves modules through its own loader, so
// import.meta.url is not a file URL here; the vitest root is the repo root.
const MOCK_PATH = path.resolve(
  process.cwd(),
  'scripts',
  'ci-mock-mcp-server.mjs',
);

type Rpc = {
  jsonrpc: string;
  id?: number;
  result?: Record<string, unknown>;
  error?: { code: number; message: string };
};

async function session(): Promise<{
  send: (request: Record<string, unknown>) => void;
  next: () => Promise<Rpc>;
  close: () => void;
}> {
  const child = spawn(process.execPath, [MOCK_PATH], {
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  const pending: Rpc[] = [];
  let buffer = '';
  let resolveNext: ((value: Rpc) => void) | null = null;
  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk: string) => {
    buffer += chunk;
    let index = buffer.indexOf('\n');
    while (index !== -1) {
      const line = buffer.slice(0, index).trim();
      buffer = buffer.slice(index + 1);
      index = buffer.indexOf('\n');
      if (!line) continue;
      const message = JSON.parse(line) as Rpc;
      if (resolveNext) {
        const done = resolveNext;
        resolveNext = null;
        done(message);
      } else {
        pending.push(message);
      }
    }
  });
  const next = () =>
    pending.length > 0
      ? Promise.resolve(pending.shift() as Rpc)
      : new Promise<Rpc>((resolve) => {
          resolveNext = resolve;
        });
  return {
    send: (request) => child.stdin.write(`${JSON.stringify(request)}\n`),
    next,
    close: () => child.kill(),
  };
}

describe('ci-mock-mcp-server', () => {
  it('answers initialize, tools/list and tools/call', async () => {
    const s = await session();
    try {
      s.send({
        jsonrpc: '2.0',
        id: 1,
        method: 'initialize',
        params: { protocolVersion: '2025-06-18' },
      });
      const init = await s.next();
      expect(init.result?.serverInfo).toMatchObject({ name: 'ci-mock-mcp' });
      expect(init.result?.protocolVersion).toBe('2025-06-18');

      s.send({ jsonrpc: '2.0', id: 2, method: 'tools/list' });
      const list = await s.next();
      const tools =
        (list.result?.tools as Array<{
          name: string;
          inputSchema?: { type?: string };
        }>) ?? [];
      expect(tools.map((tool) => tool.name)).toEqual([
        'mock_echo',
        'mock_add',
        'mock_now',
      ]);
      // rmcp requires inputSchema on every listed tool; without it the whole
      // tools/list result fails to deserialize (#3471 G1.1).
      for (const tool of tools) {
        expect(tool.inputSchema).toMatchObject({ type: 'object' });
      }

      s.send({
        jsonrpc: '2.0',
        id: 3,
        method: 'tools/call',
        params: { name: 'mock_add' },
      });
      const call = await s.next();
      expect(call.result?.isError).toBe(false);
    } finally {
      s.close();
    }
  });

  it('errors on an unknown tool and stays silent for notifications', async () => {
    const s = await session();
    try {
      s.send({
        jsonrpc: '2.0',
        id: 1,
        method: 'tools/call',
        params: { name: 'nope' },
      });
      const error = await s.next();
      expect(error.error?.code).toBe(-32602);

      s.send({ jsonrpc: '2.0', method: 'notifications/initialized' });
      s.send({ jsonrpc: '2.0', id: 2, method: 'ping' });
      const pong = await s.next();
      expect(pong.id).toBe(2); // the notification produced no line of its own
      expect(pong.result).toEqual({});
    } finally {
      s.close();
    }
  });
});
