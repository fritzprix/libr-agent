// Local OpenAI-compatible mock LLM server for CI UI snapshots (#3426).
//
// The snapshot runner (scripts/ci-ui-snapshot.mjs) starts this server before
// launching the app and points the app at it with LIBRAGENT_LLM_BASE_URL, so
// screens can script exact LLM answers — HTTP errors, streamed text, tool
// calls — with no API key and no external network call. Zero external
// dependencies: Node's built-in node:http only.
//
// Script semantics: `queue(spec)` appends one scripted response; every
// POST */chat/completions consumes the next entry (an entry with `times`
// repeats that many times, so "fail N times then succeed" is N-1 error
// entries plus the success, and "stay failing" is a large `times`). When the
// script runs dry the server answers with a plain-text success so an
// unscripted turn completes instead of hanging. `reset()` clears the script
// between screens.
import { createServer } from 'node:http';

export const MOCK_MODEL = 'ci-mock';
const DEFAULT_TEXT = 'Mock LLM server: no scripted response for this call.';
const MAX_TIMES = 100;
const MAX_DELAY_MS = 60_000;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Validates one `llm:` step value and returns the script entry to queue.
 * Exactly one response kind: `status` (HTTP error), `toolCall`
 * ({name, arguments?}), or streamed content — `text` (the answer),
 * `reasoning` (the model's thinking channel, emitted as
 * `delta.reasoning_content` before the answer, #3479), or `text` and
 * `reasoning` combined. `times` (repeat count) and `delayMs` (pause before
 * each SSE chunk) are optional.
 */
export function normalizeLlmSpec(spec) {
  if (!spec || typeof spec !== 'object' || Array.isArray(spec)) {
    throw new Error(
      'llm step requires an object with status, text, reasoning, or toolCall',
    );
  }
  const hasStatus = spec.status !== undefined;
  const hasToolCall = spec.toolCall !== undefined;
  const hasStream = spec.text !== undefined || spec.reasoning !== undefined;
  if (
    (hasStatus && (hasToolCall || hasStream)) ||
    (hasToolCall && (hasStatus || hasStream))
  ) {
    throw new Error(
      'llm step requires exactly one of status, text/reasoning, or toolCall',
    );
  }
  if (!hasStatus && !hasToolCall && !hasStream) {
    throw new Error(
      'llm step requires text, reasoning, or both (or status / toolCall)',
    );
  }
  const entry = { times: 1, delayMs: 0, hold: false };
  if (spec.status !== undefined) {
    if (
      !Number.isInteger(spec.status) ||
      spec.status < 100 ||
      spec.status > 599
    ) {
      throw new Error(
        'llm step status must be an HTTP status integer (100-599)',
      );
    }
    entry.status = spec.status;
  }
  if (spec.text !== undefined) {
    if (typeof spec.text !== 'string') {
      throw new Error('llm step text must be a string');
    }
    entry.text = spec.text;
  }
  if (spec.reasoning !== undefined) {
    if (typeof spec.reasoning !== 'string') {
      throw new Error('llm step reasoning must be a string');
    }
    entry.reasoning = spec.reasoning;
  }
  if (spec.toolCall !== undefined) {
    const call = spec.toolCall;
    if (!call || typeof call !== 'object' || Array.isArray(call)) {
      throw new Error('llm step toolCall must be an object');
    }
    if (typeof call.name !== 'string' || !call.name.trim()) {
      throw new Error('llm step toolCall requires a non-empty name');
    }
    const args = call.arguments ?? {};
    const isObject =
      typeof args === 'object' && args !== null && !Array.isArray(args);
    if (!isObject && typeof args !== 'string') {
      throw new Error(
        'llm step toolCall arguments must be an object or a JSON string',
      );
    }
    entry.toolCall = {
      name: call.name,
      arguments: typeof args === 'string' ? args : JSON.stringify(args),
    };
  }
  if (spec.times !== undefined) {
    if (
      !Number.isInteger(spec.times) ||
      spec.times < 1 ||
      spec.times > MAX_TIMES
    ) {
      throw new Error(`llm step times must be an integer 1-${MAX_TIMES}`);
    }
    entry.times = spec.times;
  }
  if (spec.delayMs !== undefined) {
    if (
      !Number.isInteger(spec.delayMs) ||
      spec.delayMs < 0 ||
      spec.delayMs > MAX_DELAY_MS
    ) {
      throw new Error(`llm step delayMs must be an integer 0-${MAX_DELAY_MS}`);
    }
    entry.delayMs = spec.delayMs;
  }
  if (spec.hold !== undefined) {
    if (typeof spec.hold !== 'boolean') {
      throw new Error('llm step hold must be a boolean');
    }
    // #3589: park the turn mid-stream so the app stays in a guarded status
    // (Busy/Queued) until `release()` — deterministic on every OS runner.
    entry.hold = spec.hold;
  }
  entry.remaining = entry.times;
  return entry;
}

// One SSE chunk in the OpenAI chat.completion.chunk shape the Rust executor's
// stream parser reads (src-tauri/llm-client/src/stream.rs).
function chunkJson(delta, finishReason = null, usage = null) {
  return JSON.stringify({
    id: 'chatcmpl-mock',
    object: 'chat.completion.chunk',
    created: Math.floor(Date.now() / 1000),
    model: MOCK_MODEL,
    choices: [{ index: 0, delta, logprobs: null, finish_reason: finishReason }],
    usage,
  });
}

// Final usage chunk of every streamed text response (#3469): the app asks
// for usage with stream_options.include_usage (openai.rs), so a snapshot can
// show real speed and cache values. stream.rs usage_of reads
// prompt_tokens_details.cached_tokens, which drives the cache badge.
const MOCK_USAGE = {
  prompt_tokens: 120,
  completion_tokens: 24,
  total_tokens: 144,
  prompt_tokens_details: { cached_tokens: 96 },
};

function sseChunks(entry) {
  if (entry.toolCall) {
    return [
      chunkJson({
        role: 'assistant',
        content: null,
        tool_calls: [
          {
            index: 0,
            id: 'call_mock_0',
            type: 'function',
            function: { name: entry.toolCall.name, arguments: '' },
          },
        ],
      }),
      chunkJson({
        tool_calls: [
          { index: 0, function: { arguments: entry.toolCall.arguments } },
        ],
      }),
      chunkJson({}, 'tool_calls'),
    ];
  }
  const chunks = [chunkJson({ role: 'assistant', content: '' })];
  if (entry.reasoning !== undefined) {
    // Reasoning models emit the thinking channel first; the stream parser
    // reads `reasoning_content` into the accumulated thinking
    // (src-tauri/llm-client/src/stream.rs), which drives ThinkingBubble.
    chunks.push(chunkJson({ reasoning_content: entry.reasoning }));
  }
  if (entry.text !== undefined) {
    chunks.push(chunkJson({ content: entry.text }));
  } else if (entry.reasoning === undefined) {
    // Defensive: a streamed entry always carries text or reasoning (the
    // unscripted fallback sets text explicitly), so this keeps the old
    // default-text behaviour for any future kindless path.
    chunks.push(chunkJson({ content: DEFAULT_TEXT }));
  }
  chunks.push(chunkJson({}, 'stop'));
  chunks.push(chunkJson({}, null, MOCK_USAGE));
  return chunks;
}

/** Starts the mock server object; call `start()` to bind an ephemeral port. */
export function createMockLlmServer() {
  const script = [];
  const calls = [];
  let baseUrl = null;

  function nextEntry() {
    if (!script.length) return null;
    const entry = script[0];
    entry.remaining -= 1;
    if (entry.remaining <= 0) script.shift();
    return entry;
  }

  // Streams parked mid-turn by `hold: true` entries; `release()` unparks them.
  const heldStreams = new Set();

  async function stream(res, entry) {
    res.writeHead(200, {
      'content-type': 'text/event-stream',
      'cache-control': 'no-cache',
      connection: 'keep-alive',
    });
    const chunks = sseChunks(entry);
    // A held entry omits the terminating stop+usage chunks until released;
    // the app keeps the workflow Busy while the stream is open.
    const held = entry.hold;
    const head = held ? chunks.slice(0, -2) : chunks;
    const tail = held ? chunks.slice(-2) : [];
    try {
      for (const chunk of head) {
        if (entry.delayMs) await sleep(entry.delayMs);
        if (res.destroyed || res.writableEnded) return;
        res.write(`data: ${chunk}\n\n`);
      }
      if (held) {
        await new Promise((resolve) => {
          const wake = () => {
            heldStreams.delete(wake);
            resolve();
          };
          heldStreams.add(wake);
          res.once('close', wake);
        });
        if (res.destroyed || res.writableEnded) return;
        for (const chunk of tail) {
          res.write(`data: ${chunk}\n\n`);
        }
      }
      res.end('data: [DONE]\n\n');
    } catch {
      res.destroy();
    }
  }

  const server = createServer((req, res) => {
    let body = '';
    req.on('data', (chunk) => {
      body += chunk;
    });
    req.on('error', () => res.destroy());
    req.on('end', () => {
      const pathname = new URL(req.url, 'http://127.0.0.1').pathname;
      if (req.method === 'POST' && pathname.endsWith('/chat/completions')) {
        calls.push({ path: pathname, body });
        const entry = nextEntry() ?? { text: DEFAULT_TEXT };
        if (entry.status !== undefined) {
          const payload = JSON.stringify({
            error: {
              message: `Mock LLM scripted error ${entry.status}`,
              type: 'mock_server_error',
              code: entry.status,
            },
          });
          res.writeHead(entry.status, {
            'content-type': 'application/json',
            'content-length': Buffer.byteLength(payload),
          });
          res.end(payload);
          return;
        }
        void stream(res, entry);
        return;
      }
      if (req.method === 'GET' && pathname.endsWith('/models')) {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ object: 'list', data: [] }));
        return;
      }
      res.writeHead(404, { 'content-type': 'application/json' });
      res.end(
        JSON.stringify({
          error: {
            message: `Mock LLM server: no route for ${req.method} ${pathname}`,
          },
        }),
      );
    });
  });

  return {
    calls,
    get baseUrl() {
      return baseUrl;
    },
    start() {
      return new Promise((resolve, reject) => {
        server.once('error', reject);
        server.listen(0, '127.0.0.1', () => {
          baseUrl = `http://127.0.0.1:${server.address().port}/v1`;
          resolve(baseUrl);
        });
      });
    },
    queue(spec) {
      const entry = normalizeLlmSpec(spec);
      script.push(entry);
      return entry;
    },
    reset() {
      script.length = 0;
      calls.length = 0;
    },
    release() {
      const pending = [...heldStreams];
      heldStreams.clear();
      for (const wake of pending) wake();
      return pending.length;
    },
    close() {
      return new Promise((resolve) => {
        server.closeAllConnections?.();
        server.close(() => resolve());
        // close() waits for keep-alive sockets to drain; never hang on one.
        setTimeout(resolve, 2000).unref?.();
      });
    },
  };
}
