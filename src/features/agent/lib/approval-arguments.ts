/**
 * Humanized one-line summaries for pending approval arguments (#3570).
 *
 * The approval card previously showed only raw JSON; laymen had to parse
 * `{"command":"rm -rf …"}` blobs before deciding on a high-risk action. This
 * helper extracts the one value that actually matters per tool family — the
 * command for shell tools, the path for file tools — so the card can lead
 * with readable text and keep the JSON as an expandable details layer.
 *
 * The shell-tool name set mirrors the backend policy matcher
 * (`src-tauri/src/mcp/builtin/workspace/code_execution/shell/policy/mod.rs`,
 * `is_shell_tool_name`) so frontend and backend agree on what "shell tool"
 * means.
 */

export type ApprovalArgumentSummary =
  | { kind: 'command'; text: string }
  | { kind: 'path'; text: string };

/** Mirrors `is_shell_tool_name` on the Rust side (last `__` segment). */
const SHELL_TOOL_NAMES = new Set([
  'runShell',
  'runInPersistentShell',
  'spawnProcess',
  'runPowerShell',
  'runInPersistentPowerShell',
  'runCmd',
  'runInPersistentCmd',
]);

const COMMAND_KEYS = ['command', 'script', 'cmd'];
const PATH_KEYS = ['path', 'file_path', 'filePath', 'directory', 'dir'];

const MAX_SUMMARY_LENGTH = 120;

function oneLine(text: string): string {
  const flat = text.replace(/\s+/g, ' ').trim();
  return flat.length > MAX_SUMMARY_LENGTH
    ? `${flat.slice(0, MAX_SUMMARY_LENGTH - 1)}…`
    : flat;
}

function firstString(
  record: Record<string, unknown>,
  keys: string[],
): string | null {
  for (const key of keys) {
    const value = record[key];
    if (typeof value === 'string' && value.trim().length > 0) {
      return oneLine(value);
    }
  }
  return null;
}

/**
 * Returns a one-line summary for shell/file tool arguments, or `null` when no
 * single value dominates (the card then falls back to the JSON-only layout).
 */
export function summarizeApprovalArguments(
  toolName: string,
  args: unknown,
): ApprovalArgumentSummary | null {
  if (typeof args !== 'object' || args === null || Array.isArray(args)) {
    return null;
  }
  const record = args as Record<string, unknown>;
  const baseName = toolName.split('__').pop() ?? toolName;

  if (SHELL_TOOL_NAMES.has(baseName)) {
    const command = firstString(record, COMMAND_KEYS);
    return command ? { kind: 'command', text: command } : null;
  }

  const path = firstString(record, PATH_KEYS);
  return path ? { kind: 'path', text: path } : null;
}
