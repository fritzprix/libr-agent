import type { Message } from '@/models/chat';
import { z } from 'zod';
import { getLogger } from '@/lib/logger';
import { ALL_BUILTIN_SERVICE_ALIASES } from './generated/builtin-services';

const logger = getLogger('tool-call-utils');

/**
 * Schema for validating tool arguments.
 * Ensures parsed JSON is an object (not array, null, or primitive).
 */
const ToolArgumentsSchema = z.record(z.unknown());

/**
 * Checks if a tool result message contains an error.
 *
 * SSOT: `metadata.toolError` from the backend. Also accepts `Message.error`
 * for LLM/service failure payloads attached to messages.
 */
export function hasToolCallError(toolResult?: Message): boolean {
  if (toolResult?.metadata?.toolError === true) {
    return true;
  }

  if (toolResult?.error) {
    return true;
  }

  return false;
}

/**
 * Splits tool error text into the first paragraph and the remainder.
 *
 * Producers (`error_guidance/guidance.rs`, `llm/tool_execution/results.rs`,
 * `mcp/error_normalization.rs`, shell I/O) write a short human-readable
 * first paragraph, a blank line, then model-facing guidance. `summary` is
 * the text before the first blank line; `rest` is the remainder, trimmed
 * (empty string when the text has no blank line). A blank line is two line
 * breaks with only spaces or tabs between them.
 */
export function splitToolErrorText(text: string): {
  summary: string;
  rest: string;
} {
  const match = /\r?\n[ \t]*\r?\n/.exec(text);
  if (!match) {
    return { summary: text, rest: '' };
  }
  return {
    summary: text.slice(0, match.index),
    rest: text.slice(match.index + match[0].length).trim(),
  };
}

/**
 * Joins the text items of a tool result message (error text lives in them).
 * Non-text content items are ignored; returns '' when there is no text.
 */
export function getToolErrorText(toolResult?: Message): string {
  return (toolResult?.content ?? [])
    .flatMap((item) => (item.type === 'text' ? [item.text] : []))
    .join('');
}

/**
 * Checks if a tool result message contains a UI resource.
 * UI resources are content items with type 'resource' and a mimeType,
 * or multimedia content like 'image', 'audio', and 'video'.
 */
export function hasUIResource(toolResult?: Message): boolean {
  if (!toolResult?.content) return false;

  return toolResult.content.some((c) => {
    // 1. Rich UI Resources (mcp-ui)
    if (c.type === 'resource' && c.resource?.mimeType) return true;

    // 2. Multimedia content
    if (c.type === 'image' || c.type === 'audio' || c.type === 'video')
      return true;

    return false;
  });
}

/**
 * Reads MCP structured_content mirrored onto a tool-result message as
 * `metadata.structuredContent`. Returns `undefined` when absent.
 */
export function getToolStructuredContent(toolResult?: Message): unknown {
  if (!toolResult?.metadata) return undefined;
  if (!('structuredContent' in toolResult.metadata)) {
    return undefined;
  }
  return toolResult.metadata.structuredContent;
}

/**
 * ─── Tool Name Utilities ─────────────────────────────────────────────────────
 *
 * All tool-name formatting/parsing lives here.
 * When the builtin naming convention changes, update ONLY this section.
 *
 * Current convention:  <service>__<tool>
 *   e.g.  planning__addScratchpad
 *         tool__listServers
 *
 * External MCP tools use the same format:  <server>__<tool>
 *   e.g.  github__search_code
 *
 * Builtin services are identified by their canonical service name (no prefix).
 * This set must mirror BuiltinServiceId::from_alias() in Rust (service_id.rs).
 */

/** All recognized builtin service aliases — synced from Rust SSOT. */
export const BUILTIN_SERVICE_NAMES = new Set<string>(
  ALL_BUILTIN_SERVICE_ALIASES,
);

/** Returns true if the raw tool name belongs to a builtin service.
 * Requires the `server__tool` delimiter — bare service names (e.g. `'planning'`)
 * are NOT considered builtin tools.
 */
export function isBuiltinTool(name: string): boolean {
  const idx = name.indexOf('__');
  if (idx <= 0 || idx + 2 >= name.length) return false;
  const server = name.slice(0, idx);
  return BUILTIN_SERVICE_NAMES.has(server);
}

/**
 * Parses a builtin tool name into its structural parts.
 * Returns null for external MCP tools or names without a known service prefix.
 *
 * @example
 * parseBuiltinToolName("planning__addScratchpad")
 * // → { serviceId: "planning", toolName: "addScratchpad" }
 */
export function parseBuiltinToolName(
  name: string,
): { serviceId: string; toolName: string } | null {
  const idx = name.indexOf('__');
  if (idx === -1) return null;
  const serviceId = name.slice(0, idx);
  const toolName = name.slice(idx + 2);
  if (!BUILTIN_SERVICE_NAMES.has(serviceId) || !toolName) return null;
  return { serviceId, toolName };
}

/**
 * Returns a human-friendly display name for any tool.
 *
 * Builtin:  "planning__addScratchpad"  → "planning / addScratchpad"
 * External: "github__search_code"      → "search_code"
 */
export function parseToolName(fullToolName: string): string {
  const parsed = parseBuiltinToolName(fullToolName);
  if (parsed) {
    return `${parsed.serviceId} / ${parsed.toolName}`;
  }
  return fullToolName.split('__').pop() || fullToolName;
}

/**
 * Safely parses tool call arguments from JSON string.
 * Returns parsed object or wraps raw string on parse error.
 * Uses Zod schema validation to ensure runtime type safety.
 */
export function parseToolArguments(
  argumentsString: string,
): Record<string, unknown> {
  try {
    const parsed = JSON.parse(argumentsString);

    // Validate parsed value is a record/object
    const validated = ToolArgumentsSchema.safeParse(parsed);

    if (validated.success) {
      return validated.data;
    } else {
      // If parsed value is not an object (e.g., array, string, number, null).
      // #3290: tool arguments can carry secrets and this logger reaches the
      // webview app log, so failure lines carry the reason only — never the
      // argument text, the parsed value, or an error message that can quote
      // argument fragments (V8 JSON.parse SyntaxErrors do).
      logger.warn(
        'Tool arguments are not an object, wrapping in value property',
      );
      return { value: parsed };
    }
  } catch {
    // JSON parsing failed — often an incomplete chunk while streaming.
    // #3290: reason only, no argument payload (see the warn path above).
    logger.debug(
      'Failed to parse tool arguments as JSON, wrapping in raw property',
    );
    return { raw: argumentsString };
  }
}

/**
 * Formats execution time in milliseconds to human-readable string.
 * Returns "Xms" for times under 1 second, "X.Xs" otherwise.
 */
export function formatExecutionTime(ms: number): string {
  if (ms < 1000) {
    return `${ms}ms`;
  }
  return `${(ms / 1000).toFixed(1)}s`;
}

/**
 * Creates a compact summary string of tool arguments.
 * Example: { path: "./src", recursive: true } -> "path: ./src, recursive: true"
 */
export function formatToolArgumentsSummary(
  args: Record<string, unknown>,
  maxLength: number = 50,
): string {
  if (!args || Object.keys(args).length === 0) return '';

  const summary = Object.entries(args)
    .map(([key, value]) => {
      let valueStr = '';
      try {
        valueStr =
          typeof value === 'object' ? JSON.stringify(value) : String(value);
      } catch {
        valueStr = String(value);
      }
      return `${key}: ${valueStr}`;
    })
    .join(', ');

  if (summary.length <= maxLength) return summary;
  return summary.slice(0, maxLength) + '...';
}
