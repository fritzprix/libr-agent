import { beforeEach, describe, it, expect, vi } from 'vitest';
import {
  hasToolCallError,
  hasUIResource,
  getToolErrorText,
  getToolStructuredContent,
  isBuiltinTool,
  parseBuiltinToolName,
  parseToolName,
  parseToolArguments,
  formatExecutionTime,
  formatToolArgumentsSummary,
  splitToolErrorText,
} from '../tool-call-utils';
import type { Message } from '@/models/chat';

// #3290: capture the logger so tests can assert what parseToolArguments
// records on parse failures — it must never receive argument payloads.
const loggerMocks = vi.hoisted(() => ({
  info: vi.fn(),
  warn: vi.fn(),
  debug: vi.fn(),
  error: vi.fn(),
  trace: vi.fn(),
}));

vi.mock('@/lib/logger', () => ({
  getLogger: () => loggerMocks,
}));

// Test helper: Create minimal valid Message objects for testing
function createTestMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: 'test-id',
    sessionId: 'test-session',
    threadId: 'test-thread',
    role: 'assistant',
    content: [],
    ...overrides,
  } as Message;
}

describe('tool-call-utils', () => {
  describe('hasToolCallError', () => {
    it('should return true if toolResult.error is present', () => {
      const message = createTestMessage({
        error: {
          displayMessage: 'Error',
          type: 'TOOL_EXECUTION_ERROR',
          recoverable: false,
        },
      });
      expect(hasToolCallError(message)).toBe(true);
    });

    it('should return true if metadata.toolError is true', () => {
      const message = createTestMessage({
        content: [{ type: 'text', text: 'failed' }],
        metadata: { toolError: true },
      });
      expect(hasToolCallError(message)).toBe(true);
    });

    it('should return false if neither error property nor toolError metadata exists', () => {
      const message = createTestMessage({
        content: [{ type: 'text', text: 'Success' }],
      });
      expect(hasToolCallError(message)).toBe(false);
    });

    it('should ignore legacy content-item isError without metadata.toolError', () => {
      const message = createTestMessage({
        content: [
          { type: 'text', text: 'Error' },
        ],
      });
      // Extra unknown props on content are not the SSOT anymore.
      expect(hasToolCallError(message)).toBe(false);
    });

    it('should return false for undefined message', () => {
      expect(hasToolCallError(undefined)).toBe(false);
    });
  });

  describe('hasUIResource', () => {
    it("should return true if content has type 'resource' and mimeType is present", () => {
      const message = createTestMessage({
        content: [
          {
            type: 'resource',
            resource: { mimeType: 'text/html', uri: 'ui://test', text: '<p>test</p>' },
          },
        ],
      });
      expect(hasUIResource(message)).toBe(true);
    });

    it("should return false if content has type 'resource' but no mimeType", () => {
      const message = createTestMessage({
        content: [
          {
            type: 'resource',
            // Intentionally missing mimeType to test runtime absence detection
            resource: { uri: 'ui://test', text: '' } as unknown as { mimeType: 'text/html'; uri: `ui://${string}`; text: string },
          },
        ],
      });
      expect(hasUIResource(message)).toBe(false);
    });

    it("should return false if content does not have type 'resource'", () => {
      const message = createTestMessage({
        content: [{ type: 'text', text: 'Hello' }],
      });
      expect(hasUIResource(message)).toBe(false);
    });

    it('should return false for undefined message', () => {
      expect(hasUIResource(undefined)).toBe(false);
    });
  });

  describe('getToolStructuredContent', () => {
    it('returns structuredContent from metadata when present', () => {
      const payload = { path: 'src/a.ts', action: 'created' };
      const message = createTestMessage({
        metadata: { structuredContent: payload },
      });
      expect(getToolStructuredContent(message)).toEqual(payload);
    });

    it('returns undefined when metadata or structuredContent is absent', () => {
      expect(getToolStructuredContent(undefined)).toBeUndefined();
      expect(getToolStructuredContent(createTestMessage())).toBeUndefined();
      expect(
        getToolStructuredContent(
          createTestMessage({ metadata: { executionTime: 12 } }),
        ),
      ).toBeUndefined();
    });
  });

  describe('parseToolName', () => {
    it('should return group/tool display for builtin tool names', () => {
      expect(parseToolName('planning__addScratchpad')).toBe(
        'planning / addScratchpad',
      );
    });

    it('should return group/tool display for builtin tool with underscore group', () => {
      expect(parseToolName('tool__listServers')).toBe(
        'tool / listServers',
      );
    });

    it('should return full name if no prefix/delimiter', () => {
      expect(parseToolName('toolName')).toBe('toolName');
    });

    it('should handle empty string', () => {
      expect(parseToolName('')).toBe('');
    });

    it('should handle external server tool (take last part after __)', () => {
      expect(parseToolName('a__b__c')).toBe('c');
    });
  });

  describe('parseToolArguments', () => {
    it('should parse valid JSON object strings', () => {
      const json = '{"key": "value", "num": 123}';
      expect(parseToolArguments(json)).toEqual({ key: 'value', num: 123 });
    });

    it('should wrap non-object JSON values (string)', () => {
      const json = '"some string"';
      expect(parseToolArguments(json)).toEqual({ value: 'some string' });
    });

    it('should wrap non-object JSON values (number)', () => {
      const json = '123';
      expect(parseToolArguments(json)).toEqual({ value: 123 });
    });

    it('should wrap non-object JSON values (array)', () => {
      const json = '[1, 2, 3]';
      expect(parseToolArguments(json)).toEqual({ value: [1, 2, 3] });
    });

    it('should wrap non-object JSON values (null)', () => {
      const json = 'null';
      expect(parseToolArguments(json)).toEqual({ value: null });
    });

    it('should return { raw: string } for invalid JSON', () => {
      const invalidJson = '{ key: "value" }'; // Invalid JSON (missing quotes on key)
      expect(parseToolArguments(invalidJson)).toEqual({ raw: invalidJson });
    });
  });

  describe('formatExecutionTime', () => {
    it('should format < 1000ms as Xms', () => {
      expect(formatExecutionTime(500)).toBe('500ms');
      expect(formatExecutionTime(0)).toBe('0ms');
      expect(formatExecutionTime(999)).toBe('999ms');
    });

    it('should format >= 1000ms as X.Xs', () => {
      expect(formatExecutionTime(1000)).toBe('1.0s');
      expect(formatExecutionTime(1500)).toBe('1.5s');
      expect(formatExecutionTime(2345)).toBe('2.3s');
    });
  });

  describe('formatToolArgumentsSummary', () => {
    it('should format simple objects', () => {
      const args = { key1: 'value1', key2: 123 };
      expect(formatToolArgumentsSummary(args)).toBe('key1: value1, key2: 123');
    });

    it('should handle JSON stringification for object values', () => {
      const args = { key: { nested: true } };
      expect(formatToolArgumentsSummary(args)).toBe('key: {"nested":true}');
    });

    it('should truncate long summaries', () => {
      const args = {
        longKey: 'This is a very long string that should be truncated',
        anotherKey: 'another value',
      };
      const result = formatToolArgumentsSummary(args, 20);
      expect(result.endsWith('...')).toBe(true);
      expect(result.length).toBeLessThanOrEqual(23); // 20 + 3 dots
    });

    it('should return empty string for empty/null args', () => {
      expect(formatToolArgumentsSummary({})).toBe('');
      // @ts-expect-error - testing invalid input
      expect(formatToolArgumentsSummary(null)).toBe('');
      // @ts-expect-error - testing invalid input
      expect(formatToolArgumentsSummary(undefined)).toBe('');
    });
  });

  describe('isBuiltinTool', () => {

    it('returns true for known builtin prefixes', () => {
      expect(isBuiltinTool('planning__addScratchpad')).toBe(true);
      expect(isBuiltinTool('tool__listServers')).toBe(true);
    });

    it('returns false for unknown prefixes', () => {
      expect(isBuiltinTool('github__search_code')).toBe(false);
      expect(isBuiltinTool('unknown__tool')).toBe(false);
    });

    it('returns false for strings without delimiter', () => {
      expect(isBuiltinTool('planning')).toBe(false);
      expect(isBuiltinTool('planning_tool')).toBe(false);
    });
  });

  describe('parseBuiltinToolName', () => {

    it('returns parsed parts for builtin tools', () => {
      expect(parseBuiltinToolName('planning__addScratchpad')).toEqual({ serviceId: 'planning', toolName: 'addScratchpad' });
    });

    it('returns null for unknown prefixes', () => {
      expect(parseBuiltinToolName('github__search_code')).toBe(null);
    });

    it('returns null for missing delimiter', () => {
      expect(parseBuiltinToolName('planning')).toBe(null);
    });

    it('returns null for empty tool name', () => {
      expect(parseBuiltinToolName('planning__')).toBe(null);
    });
  });

  describe('parseToolArguments runtime errors', () => {

    it('returns { raw } for syntax errors in JSON', () => {
      expect(parseToolArguments('{ syntaxError')).toEqual({ raw: '{ syntaxError' });
    });

    it('returns { raw } if JSON.parse throws a non-Error value', () => {
      // Mock JSON.parse to throw a string instead of an Error object
      const parseSpy = vi.spyOn(JSON, 'parse').mockImplementation(() => { throw { message: 'String error' }; });

      try {
        expect(parseToolArguments('{ syntaxError')).toEqual({ raw: '{ syntaxError' });
      } finally {
        parseSpy.mockRestore();
      }
    });
  });

  // #3290: a parse failure must not put argument text, parsed values, or
  // error messages that quote argument fragments into the webview app log.
  describe('parseToolArguments never logs argument payloads (#3290)', () => {
    const SECRET = 'sk-live-DO-NOT-LOG-9f8e7d6c5b4a';

    const loggedText = () =>
      JSON.stringify([
        ...loggerMocks.warn.mock.calls,
        ...loggerMocks.debug.mock.calls,
      ]);

    beforeEach(() => {
      loggerMocks.warn.mockClear();
      loggerMocks.debug.mockClear();
    });

    it('logs no argument text or parsed value on the not-an-object path', () => {
      const args = `"${SECRET}"`;
      expect(parseToolArguments(args)).toEqual({ value: SECRET });
      expect(loggerMocks.warn).toHaveBeenCalled();
      const logged = loggedText();
      expect(logged).not.toContain(SECRET);
      expect(logged).not.toContain(args);
    });

    it('logs no argument text on the JSON parse-failure path', () => {
      const args = `{"env":{"API_KEY":"${SECRET}"}, "path": `;
      expect(parseToolArguments(args)).toEqual({ raw: args });
      expect(loggerMocks.debug).toHaveBeenCalled();
      const logged = loggedText();
      expect(logged).not.toContain(SECRET);
      expect(logged).not.toContain(args);
      expect(logged).not.toContain('API_KEY');
    });

    it('logs no thrown value when JSON.parse throws a non-Error', () => {
      const parseSpy = vi.spyOn(JSON, 'parse').mockImplementation(() => {
        throw `fragment of ${SECRET}`;
      });
      try {
        const args = `{"env":{"API_KEY":"${SECRET}"}`;
        expect(parseToolArguments(args)).toEqual({ raw: args });
        expect(loggerMocks.debug).toHaveBeenCalled();
        const logged = loggedText();
        expect(logged).not.toContain(SECRET);
        expect(logged).not.toContain(args);
      } finally {
        parseSpy.mockRestore();
      }
    });
  });
});
// #3402: error summary split + text extraction helpers.
describe('splitToolErrorText', () => {
  it('splits the first paragraph from the model guidance', () => {
    const { summary, rest } = splitToolErrorText(
      '✗ Failed to read file\n\n💡 Suggested Recovery:\n1. Check the path',
    );
    expect(summary).toBe('✗ Failed to read file');
    expect(rest).toBe('💡 Suggested Recovery:\n1. Check the path');
  });

  it('returns an empty rest when the text has no blank line', () => {
    expect(splitToolErrorText('✗ Something failed')).toEqual({
      summary: '✗ Something failed',
      rest: '',
    });
  });

  it('handles CRLF blank lines', () => {
    const { summary, rest } = splitToolErrorText('Command failed\r\n\r\nStderr:\r\nx');
    expect(summary).toBe('Command failed');
    expect(rest).toBe('Stderr:\r\nx');
  });

  it('treats a spaces-only line as a blank line', () => {
    expect(splitToolErrorText('head\n  \ntail')).toEqual({
      summary: 'head',
      rest: 'tail',
    });
  });
});

describe('getToolErrorText', () => {
  it('joins text items and ignores non-text content', () => {
    const message = {
      content: [
        { type: 'text', text: '✗ Failed' },
        { type: 'image', data: 'x', mimeType: 'image/png' },
        { type: 'text', text: '\n\nRecovery:' },
      ],
    } as unknown as Message;
    expect(getToolErrorText(message)).toBe('✗ Failed\n\nRecovery:');
  });

  it('returns an empty string without text content', () => {
    expect(getToolErrorText(undefined)).toBe('');
    expect(getToolErrorText({ content: [] } as unknown as Message)).toBe('');
  });
});