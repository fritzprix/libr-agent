// Helpers for leftover StartupGate state in the UI snapshot runner.
//
// `startup-error-gate` / `startup-progress-gate` arm `get_startup_status`
// via `respond:` and remount the gate with `reload:`. Clearing the canned
// response is not enough: StartupGate treats error/ready as terminal and
// does not re-pull until the webview remounts. `goto /agent` also cannot
// unmount it — children never render while the gate holds. Later screens
// then time out with waitFor diag `startup-gate-error`.

export const STARTUP_GATE_ERROR = '[data-testid="startup-gate-error"]';
export const STARTUP_GATE_PROGRESS = '[data-testid="startup-gate-progress"]';

export const STARTUP_GATE_SELECTORS = [
  STARTUP_GATE_ERROR,
  STARTUP_GATE_PROGRESS,
];

/**
 * First visible startup-gate testid in an `ui/elements` reply, or null.
 * `elements` may omit `visible` (treat as visible) and `testId`.
 *
 * @param {{ elements?: Array<{ visible?: boolean, testId?: string }> }} reply
 * @returns {string | null}
 */
export function visibleStartupGateTestId(reply) {
  const list = Array.isArray(reply?.elements) ? reply.elements : [];
  const match = list.find((element) => element.visible !== false);
  if (!match) return null;
  if (typeof match.testId === 'string' && match.testId.length > 0) {
    return match.testId;
  }
  return 'startup-gate';
}
