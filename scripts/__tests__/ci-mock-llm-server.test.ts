import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';

// The helper is plain ESM JavaScript (zero dependencies, node:http only);
// load it dynamically so this TypeScript test does not need module
// declarations for .mjs files.
type MockLlmServer = {
  baseUrl: string | null;
  calls: Array<{ path: string; body: string }>;
  start: () => Promise<string>;
  queue: (spec: Record<string, unknown>) => unknown;
  reset: () => void;
  close: () => Promise<void>;
};

let createMockLlmServer: () => MockLlmServer;
let normalizeLlmSpec: (spec: unknown) => Record<string, unknown>;

let server: MockLlmServer;
let baseUrl: string;

// The Rust executor posts to `{base_url}/chat/completions` and baseUrl
// already ends with `/v1` (llm-client provider.rs request_url).
const postCompletion = (body: Record<string, unknown> = {}) =>
  fetch(`${baseUrl}/chat/completions`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ model: 'ci-mock', stream: true, ...body }),
  });

beforeAll(async () => {
  const helper = await import('../ci-mock-llm-server.mjs');
  createMockLlmServer = helper.createMockLlmServer;
  normalizeLlmSpec = helper.normalizeLlmSpec;
  server = createMockLlmServer();
  baseUrl = await server.start();
});

afterAll(async () => {
  await server.close();
});

beforeEach(() => {
  server.reset();
});

describe('ci-mock-llm-server', () => {
  it('answers unscripted calls with a default text stream', async () => {
    const response = await postCompletion();
    expect(response.status).toBe(200);
    expect(response.headers.get('content-type')).toContain('text/event-stream');
    const text = await response.text();
    expect(text).toContain('no scripted response');
    expect(text).toContain('"finish_reason":"stop"');
    expect(text.trimEnd().endsWith('data: [DONE]')).toBe(true);
  });

  it('serves a scripted HTTP error, then falls back to the default', async () => {
    server.queue({ status: 503 });
    const failure = await postCompletion();
    expect(failure.status).toBe(503);
    const body = (await failure.json()) as {
      error: { message: string; code: number };
    };
    expect(body.error.message).toContain('503');
    expect(body.error.code).toBe(503);

    const after = await postCompletion();
    expect(after.status).toBe(200);
  });

  it('repeats a scripted entry `times` times before falling back', async () => {
    server.queue({ status: 429, times: 2 });
    expect((await postCompletion()).status).toBe(429);
    expect((await postCompletion()).status).toBe(429);
    expect((await postCompletion()).status).toBe(200);
  });

  it('streams text deltas ending with finish_reason stop', async () => {
    server.queue({ text: 'hello snapshot' });
    const text = await (await postCompletion()).text();
    expect(text).toContain('"role":"assistant"');
    expect(text).toContain('"content":"hello snapshot"');
    expect(text).toContain('"finish_reason":"stop"');
    const events = text.split('\n\n').filter((event) => event.trim());
    expect(events.at(-1)).toBe('data: [DONE]');
  });

  it('streams reasoning deltas before the text answer', async () => {
    server.queue({ reasoning: 'The user said hi.', text: 'Hello!' });
    const text = await (await postCompletion()).text();
    expect(text).toContain('"reasoning_content":"The user said hi."');
    expect(text).toContain('"content":"Hello!"');
    expect(text).toContain('"finish_reason":"stop"');
    const events = text.split('\n\n').filter((event) => event.trim());
    expect(events.at(-1)).toBe('data: [DONE]');
    // role + reasoning + content + stop + usage, then [DONE] (#3479): the
    // thinking channel arrives before the answer, like a reasoning model.
    const deltas = events.slice(0, -1).map(
      (event) =>
        (
          JSON.parse((event as string).replace(/^data: /, '')) as {
            choices: Array<{ delta: Record<string, unknown> }>;
          }
        ).choices[0].delta,
    );
    expect(deltas).toHaveLength(5);
    expect(deltas[0]).toMatchObject({ role: 'assistant' });
    expect(deltas[1]).toMatchObject({
      reasoning_content: 'The user said hi.',
    });
    expect(deltas[2]).toMatchObject({ content: 'Hello!' });
  });

  it('streams a reasoning-only response without a content chunk', async () => {
    server.queue({ reasoning: 'Thinking only.' });
    const text = await (await postCompletion()).text();
    expect(text).toContain('"reasoning_content":"Thinking only."');
    expect(text).not.toContain('no scripted response');
    expect(text).toContain('"finish_reason":"stop"');
    const events = text.split('\n\n').filter((event) => event.trim());
    expect(events.at(-1)).toBe('data: [DONE]');
    // role + reasoning + stop + usage: no content chunk at all.
    expect(events).toHaveLength(5);
    const deltas = events.slice(0, -1).map(
      (event) =>
        (
          JSON.parse((event as string).replace(/^data: /, '')) as {
            choices: Array<{ delta: Record<string, unknown> }>;
          }
        ).choices[0].delta,
    );
    expect(deltas.some((delta) => 'content' in delta && delta.content)).toBe(
      false,
    );
  });

  it('ends the text stream with a usage chunk carrying cached tokens', async () => {
    server.queue({ text: 'usage snapshot' });
    const text = await (await postCompletion()).text();
    const events = text.split('\n\n').filter((event) => event.trim());
    // role + content + stop + usage, then [DONE] (#3469): the snapshot
    // screen reads real speed and cache values from this chunk.
    expect(events.at(-1)).toBe('data: [DONE]');
    const usageChunk = JSON.parse(
      (events.at(-2) as string).replace(/^data: /, ''),
    ) as { usage: Record<string, unknown> | null };
    expect(usageChunk.usage).toMatchObject({
      prompt_tokens: 120,
      completion_tokens: 24,
      total_tokens: 144,
      prompt_tokens_details: { cached_tokens: 96 },
    });
  });

  it('keeps tool-call streams without a usage chunk', async () => {
    server.queue({
      toolCall: { name: 'workspace__readFile', arguments: {} },
    });
    const text = await (await postCompletion()).text();
    expect(text).not.toContain('"usage":{');
  });

  it('streams a tool call ending with finish_reason tool_calls', async () => {
    server.queue({
      toolCall: { name: 'workspace__readFile', arguments: {} },
    });
    const text = await (await postCompletion()).text();
    expect(text).toContain('"name":"workspace__readFile"');
    expect(text).toContain('"arguments":"{}"');
    expect(text).toContain('"finish_reason":"tool_calls"');
  });

  it('delays every chunk by delayMs', async () => {
    server.queue({ text: 'slow', delayMs: 120 });
    const started = Date.now();
    await (await postCompletion()).text();
    // role + content + finish + usage chunks each wait 120ms before writing.
    expect(Date.now() - started).toBeGreaterThanOrEqual(480);
  });

  it('serves the model list and 404s unknown routes', async () => {
    const models = await fetch(`${baseUrl}/models`);
    expect(models.status).toBe(200);
    expect(await models.json()).toEqual({ object: 'list', data: [] });

    const missing = await fetch(`${baseUrl}/v1/nope`);
    expect(missing.status).toBe(404);
  });

  it('records the requests it served', async () => {
    server.queue({ text: 'recorded' });
    await postCompletion({ messages: [{ role: 'user', content: 'hi' }] });
    expect(server.calls).toHaveLength(1);
    expect(server.calls[0].path).toBe('/v1/chat/completions');
    expect(server.calls[0].body).toContain('"content":"hi"');
  });

  it('validates llm step specs', () => {
    expect(() => normalizeLlmSpec(null)).toThrow();
    expect(() => normalizeLlmSpec([])).toThrow();
    expect(() => normalizeLlmSpec({ status: 200, text: 'x' })).toThrow();
    expect(() => normalizeLlmSpec({})).toThrow();
    expect(() => normalizeLlmSpec({ status: 99 })).toThrow();
    expect(() => normalizeLlmSpec({ status: '503' })).toThrow();
    expect(() => normalizeLlmSpec({ text: 'ok', times: 0 })).toThrow();
    expect(() => normalizeLlmSpec({ text: 'ok', delayMs: -1 })).toThrow();
    expect(() => normalizeLlmSpec({ toolCall: { name: '' } })).toThrow();
    expect(() => normalizeLlmSpec({ toolCall: 'readFile' })).toThrow();
    // #3479: `reasoning` joins `text` as the streamed-content kind.
    expect(() => normalizeLlmSpec({ reasoning: 42 })).toThrow();
    expect(() => normalizeLlmSpec({ status: 200, reasoning: 'x' })).toThrow();
    expect(() =>
      normalizeLlmSpec({ toolCall: { name: 'x' }, reasoning: 'y' }),
    ).toThrow();

    expect(normalizeLlmSpec({ status: 503, times: 3 })).toMatchObject({
      status: 503,
      times: 3,
      remaining: 3,
    });
    expect(normalizeLlmSpec({ text: 'x' })).toMatchObject({
      text: 'x',
      times: 1,
      remaining: 1,
      delayMs: 0,
    });
    expect(normalizeLlmSpec({ reasoning: 'x' })).toMatchObject({
      reasoning: 'x',
      times: 1,
      remaining: 1,
      delayMs: 0,
    });
    expect(normalizeLlmSpec({ text: 'x', reasoning: 'y' })).toMatchObject({
      text: 'x',
      reasoning: 'y',
      times: 1,
      remaining: 1,
      delayMs: 0,
    });
    expect(
      normalizeLlmSpec({ toolCall: { name: 'workspace__readFile' } }),
    ).toMatchObject({
      toolCall: { name: 'workspace__readFile', arguments: '{}' },
    });
  });

  it('stops accepting connections after close', async () => {
    const temporary = createMockLlmServer();
    const temporaryUrl = await temporary.start();
    await temporary.close();
    await expect(fetch(`${temporaryUrl}/models`)).rejects.toThrow();
  });
});
