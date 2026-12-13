// A minimal stdio MCP server for the UI snapshot runner (#3471).
//
// Speaks line-delimited JSON-RPC 2.0 on stdin/stdout: enough for the app to
// connect and discover tools (initialize, tools/list, tools/call, ping).
// Requests without an id are notifications and get no response. Zero
// dependencies, node:readline only.

import { createInterface } from 'node:readline';
import { pathToFileURL } from 'node:url';

// rmcp 0.10 requires `inputSchema` on every listed tool: Tool.input_schema is
// not optional (rmcp-0.10.0/src/model/tool.rs:25), so a tool without it fails
// the whole tools/list deserialization and discovery reports
// "Unexpected response type" (#3471 G1.1).
export const MOCK_TOOLS = [
  {
    name: 'mock_echo',
    description: 'Echo the input back.',
    inputSchema: {
      type: 'object',
      properties: { text: { type: 'string' } },
    },
  },
  {
    name: 'mock_add',
    description: 'Add two numbers.',
    inputSchema: {
      type: 'object',
      properties: { a: { type: 'number' }, b: { type: 'number' } },
    },
  },
  {
    name: 'mock_now',
    description: 'Return the current UTC time.',
    inputSchema: { type: 'object', properties: {} },
  },
];

const PROTOCOL_VERSION = '2024-11-05';

/** Pure request router: returns the response object, or null for a notification. */
export function handle(request) {
  if (!request || typeof request !== 'object') return null;
  const { id, method, params } = request;
  if (id === undefined || id === null) return null; // notification
  if (method === 'initialize') {
    return {
      jsonrpc: '2.0',
      id,
      result: {
        protocolVersion:
          params && typeof params.protocolVersion === 'string'
            ? params.protocolVersion
            : PROTOCOL_VERSION,
        capabilities: { tools: { listChanged: false } },
        serverInfo: { name: 'ci-mock-mcp', version: '0.0.0' },
      },
    };
  }
  if (method === 'tools/list') {
    return { jsonrpc: '2.0', id, result: { tools: MOCK_TOOLS } };
  }
  if (method === 'tools/call') {
    const name = params && params.name;
    if (!MOCK_TOOLS.some((tool) => tool.name === name)) {
      return {
        jsonrpc: '2.0',
        id,
        error: { code: -32602, message: `unknown tool: ${name}` },
      };
    }
    return {
      jsonrpc: '2.0',
      id,
      result: {
        content: [{ type: 'text', text: `mock tool ${name} ran` }],
        isError: false,
      },
    };
  }
  if (method === 'ping') {
    return { jsonrpc: '2.0', id, result: {} };
  }
  return {
    jsonrpc: '2.0',
    id,
    error: { code: -32601, message: `method not found: ${method}` },
  };
}

const isMain =
  process.argv[1] !== undefined &&
  import.meta.url === pathToFileURL(process.argv[1]).href;

if (isMain) {
  const lines = createInterface({ input: process.stdin });
  lines.on('line', (line) => {
    if (!line.trim()) return;
    let request;
    try {
      request = JSON.parse(line);
    } catch {
      return;
    }
    const response = handle(request);
    if (response !== null)
      process.stdout.write(`${JSON.stringify(response)}\n`);
  });
}
