import { invoke } from '@tauri-apps/api/core';
import { e2eBridgeReady, isE2eBridgeActive } from '@/lib/e2e-ui-bridge';
import { getLogger } from '@/lib/logger';
import { recordStartupIpcCall } from '@/lib/performance/startup-metrics';

const logger = getLogger('RustBackendClient');

interface SafeInvokeOptions {
  shouldSuppressErrorLogging?: (error: unknown) => boolean;
  loggedArgs?: Record<string, unknown> | null;
}

/**
 * A wrapper around Tauri's `invoke` function that provides centralized
 * logging and error handling for all backend calls.
 *
 * @template T The expected return type of the invoked command.
 * @param cmd The name of the command to invoke on the backend.
 * @param args Optional arguments for the command.
 * @returns A promise that resolves with the result of the command.
 * @throws Rethrows the error from the backend if the invocation fails.
 * @internal
 */
export async function safeInvoke<T>(
  cmd: string,
  args?: Record<string, unknown>,
  options?: SafeInvokeOptions,
): Promise<T> {
  const startedAt =
    typeof performance !== 'undefined' ? performance.now() : Date.now();

  try {
    logger.debug('invoke', {
      cmd,
      args: options?.loggedArgs === undefined ? args : options.loggedArgs,
    });
    // Debug-only fail-invoke injection (#3604): a running e2e run can arm a
    // reject for this exact command so failure toasts can be captured.
    // This probe costs one extra IPC round trip per call, so it only runs
    // while the debug E2E control plane is active (#3646 G1.1) — normal and
    // release runs never pay for it. At mount time the active flag is still
    // false because the `e2e_ui_enabled` ping is in flight, so await that
    // readiness before deciding: an ungated flag read skips the probes on
    // exactly the mount-time invokes `respond:` must intercept after a
    // `reload:` step (#3806 G1.1). The wait is capped and costs nothing
    // once the bridge settled (resolved promise) or never started.
    if (isE2eBridgeActive() || (await e2eBridgeReady())) {
      let injected: boolean | null = null;
      try {
        injected = await invoke<boolean | null>('e2e_take_invoke_failure', {
          command: cmd,
        });
      } catch {
        // Platform without the debug command (e.g. plain browser dev): no injection.
      }
      if (injected === true) {
        throw new Error(`E2E injected failure for ${cmd}`);
      }
      // Debug-only invoke-delay injection (#3825): a running e2e run can arm
      // a pending window for this exact command so in-flight states (the
      // session hydration overlay) can be captured. The wait happens before
      // the real invoke, so the caller's loading state stays visible.
      let delayMs: number | null = null;
      try {
        delayMs = await invoke<number | null>('e2e_take_invoke_delay', {
          command: cmd,
        });
      } catch {
        // Platform without the debug command (e.g. plain browser dev): no injection.
      }
      if (delayMs !== null && delayMs > 0) {
        await new Promise((resolve) => setTimeout(resolve, delayMs));
      }
      // Debug-only canned invoke responses (#3798): a running e2e run can
      // arm a payload for this exact command so mount-time toasts (which
      // fire before any screen step can arm anything) can be captured after
      // a `reload:` step re-mounts the app.
      let canned: unknown = null;
      try {
        canned = await invoke<unknown>('e2e_take_invoke_response', {
          command: cmd,
        });
      } catch {
        // Platform without the debug command (e.g. plain browser dev): no injection.
      }
      if (canned !== null && canned !== undefined) {
        return canned as T;
      }
    }
    const result = await invoke<T>(cmd, args ?? {});
    const durationMs =
      (typeof performance !== 'undefined' ? performance.now() : Date.now()) -
      startedAt;
    recordStartupIpcCall(cmd, durationMs, true);
    return result;
  } catch (err) {
    const durationMs =
      (typeof performance !== 'undefined' ? performance.now() : Date.now()) -
      startedAt;
    recordStartupIpcCall(cmd, durationMs, false);
    if (options?.shouldSuppressErrorLogging?.(err) === true) {
      logger.info('invoke ended without error-level logging', { cmd, err });
    } else {
      logger.error('invoke failed', { cmd, err });
    }
    throw err instanceof Error
      ? err
      : new Error(typeof err === 'string' ? err : String(err));
  }
}
