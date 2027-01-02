import { spawnSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const require = createRequire(import.meta.url);
const RUNNER_PATH = require.resolve('../run-rust-tests-sequential.cjs');
const {
  enabledFeatureSet,
  featureGatedTargets,
  isTransientWindowsExecFailure,
  maxAttemptsFor,
  runCargoTest,
  runCargoTestWithRetries,
  writeCapturedOutput,
  cargoLabel,
  targetTimeoutMs,
  DEFAULT_TARGET_TIMEOUT_MS,
  MAX_ATTEMPTS_WINDOWS,
  RETRY_BASE_DELAY_MS,
} = require('../run-rust-tests-sequential.cjs') as {
  enabledFeatureSet: (
    passthrough: string[],
    featureMap: Record<string, string[]>,
  ) => Set<string>;
  featureGatedTargets: (
    passthrough: string[],
    cargoTestTargets: Array<{ name: string; required_features?: string[] }>,
    featureMap: Record<string, string[]>,
  ) => Array<{ name: string; required: string[] }>;
  isTransientWindowsExecFailure: (output: string) => boolean;
  maxAttemptsFor: (platform: NodeJS.Platform) => number;
  runCargoTest: (
    cargoArgs: string[],
    deps?: {
      spawnSync?: (
        cmd: string,
        args: string[],
        opts: Record<string, unknown>,
      ) => {
        status: number | null;
        stdout?: string;
        stderr?: string;
        error?: Error & { code?: string };
        pid?: number;
      };
      writeCapturedOutput?: (stdout: string, stderr: string) => void;
      log?: (message: string) => void;
      timeoutMs?: number;
    },
  ) => { status: number; output: string; timedOut?: boolean };
  runCargoTestWithRetries: (
    cargoArgs: string[],
    targetLabel: string,
    deps?: {
      runCargoTest?: (cargoArgs: string[]) => {
        status: number;
        output: string;
        timedOut?: boolean;
      };
      sleepMs?: (ms: number) => void;
      maxAttempts?: number;
    },
  ) => number;
  writeCapturedOutput: (
    stdout: string,
    stderr: string,
    deps?: {
      writeSync?: (
        fd: number,
        buffer: Buffer,
        offset: number,
        length: number,
        position: number | null,
      ) => number;
      stdoutFd?: number;
      stderrFd?: number;
      sleepMs?: (ms: number) => void;
    },
  ) => void;
  cargoLabel: (cargoArgs: string[]) => string;
  targetTimeoutMs: (env?: Record<string, string | undefined>) => number;
  DEFAULT_TARGET_TIMEOUT_MS: number;
  MAX_ATTEMPTS_WINDOWS: number;
  RETRY_BASE_DELAY_MS: number;
};

/** Output shape Windows Defender produces when it locks a freshly linked test exe. */
const TRANSIENT_OUTPUT =
  'error: failed to execute process: Cannot execute ...: os error 5';
const FATAL_OUTPUT = 'test result: FAILED. assertion failed: left == right';

describe('rust-tests-sequential retry policy', () => {
  let consoleError: ReturnType<typeof vi.spyOn>;

  beforeEach(() => {
    consoleError = vi.spyOn(console, 'error').mockImplementation(() => {});
  });

  afterEach(() => {
    consoleError.mockRestore();
  });

  describe('isTransientWindowsExecFailure', () => {
    it('classifies exec-lock failures as transient', () => {
      expect(isTransientWindowsExecFailure(TRANSIENT_OUTPUT)).toBe(true);
      expect(isTransientWindowsExecFailure('never executed')).toBe(true);
      expect(isTransientWindowsExecFailure('Access is denied.')).toBe(true);
      expect(isTransientWindowsExecFailure('액세스가 거부되었습니다')).toBe(
        true,
      );
    });

    it('does not classify real test failures as transient', () => {
      expect(isTransientWindowsExecFailure(FATAL_OUTPUT)).toBe(false);
      expect(isTransientWindowsExecFailure('')).toBe(false);
    });
  });

  describe('maxAttemptsFor', () => {
    it('allows 5 attempts on Windows only', () => {
      expect(maxAttemptsFor('win32')).toBe(MAX_ATTEMPTS_WINDOWS);
      expect(MAX_ATTEMPTS_WINDOWS).toBe(5);
      expect(maxAttemptsFor('linux')).toBe(1);
      expect(maxAttemptsFor('darwin')).toBe(1);
    });
  });

  describe('runCargoTestWithRetries', () => {
    it('retries a persistent transient failure up to the attempt cap', () => {
      const sleeps: number[] = [];
      let calls = 0;
      const status = runCargoTestWithRetries(['--test', 'x'], 'x', {
        runCargoTest: () => {
          calls += 1;
          return { status: 1, output: TRANSIENT_OUTPUT };
        },
        sleepMs: (ms) => sleeps.push(ms),
        maxAttempts: MAX_ATTEMPTS_WINDOWS,
      });
      expect(calls).toBe(MAX_ATTEMPTS_WINDOWS);
      expect(status).toBe(1);
      // Linear backoff: attempt N waits N * 2s; no sleep after the last attempt.
      expect(sleeps).toEqual([
        RETRY_BASE_DELAY_MS,
        RETRY_BASE_DELAY_MS * 2,
        RETRY_BASE_DELAY_MS * 3,
        RETRY_BASE_DELAY_MS * 4,
      ]);
    });

    it('returns 0 as soon as a retry succeeds', () => {
      const sleeps: number[] = [];
      let calls = 0;
      const status = runCargoTestWithRetries(['--lib'], 'lib', {
        runCargoTest: () => {
          calls += 1;
          return calls <= 2
            ? { status: 1, output: TRANSIENT_OUTPUT }
            : { status: 0, output: '' };
        },
        sleepMs: (ms) => sleeps.push(ms),
        maxAttempts: MAX_ATTEMPTS_WINDOWS,
      });
      expect(status).toBe(0);
      expect(calls).toBe(3);
      expect(sleeps).toEqual([RETRY_BASE_DELAY_MS, RETRY_BASE_DELAY_MS * 2]);
    });

    it('returns early without retrying when the failure is not transient', () => {
      const sleeps: number[] = [];
      let calls = 0;
      const status = runCargoTestWithRetries(['--test', 'y'], 'y', {
        runCargoTest: () => {
          calls += 1;
          return { status: 101, output: FATAL_OUTPUT };
        },
        sleepMs: (ms) => sleeps.push(ms),
        maxAttempts: MAX_ATTEMPTS_WINDOWS,
      });
      expect(status).toBe(101);
      expect(calls).toBe(1);
      expect(sleeps).toEqual([]);
    });

    it('never retries on platforms where the attempt cap is 1', () => {
      const sleeps: number[] = [];
      let calls = 0;
      const status = runCargoTestWithRetries(['--lib'], 'lib', {
        runCargoTest: () => {
          calls += 1;
          return { status: 1, output: TRANSIENT_OUTPUT };
        },
        sleepMs: (ms) => sleeps.push(ms),
        maxAttempts: maxAttemptsFor('linux'),
      });
      expect(status).toBe(1);
      expect(calls).toBe(1);
      expect(sleeps).toEqual([]);
    });
  });

  describe('writeCapturedOutput', () => {
    /** >64 KB so a single pipe write cannot accept the whole payload. */
    const CARGO_TAIL =
      'failures:\n    big_suite::the_failing_test\ntest result: FAILED. 0 passed; 1 failed\n';
    const BIG_STDOUT = `${'ok\n'.repeat(20_000)}${CARGO_TAIL}`;

    it('writes stdout and stderr through writeSync before returning', () => {
      const writes: Array<{ fd: number; data: string }> = [];
      const stderr = 'error: test failed, to rerun pass --lib\n';
      writeCapturedOutput(BIG_STDOUT, stderr, {
        writeSync: (fd, buffer, offset, length) => {
          writes.push({
            fd,
            data: buffer.subarray(offset, offset + length).toString(),
          });
          return length;
        },
        stdoutFd: 1,
        stderrFd: 2,
      });
      expect(writes).toEqual([
        { fd: 1, data: BIG_STDOUT },
        { fd: 2, data: stderr },
      ]);
      expect(writes[0]?.data).toContain('failures:');
      expect(writes[0]?.data).toContain('test result: FAILED');
    });

    it('skips empty streams', () => {
      const writes: Array<{ fd: number; data: string }> = [];
      writeCapturedOutput('', 'only-err\n', {
        writeSync: (fd, buffer, offset, length) => {
          writes.push({
            fd,
            data: buffer.subarray(offset, offset + length).toString(),
          });
          return length;
        },
        stdoutFd: 1,
        stderrFd: 2,
      });
      expect(writes).toEqual([{ fd: 2, data: 'only-err\n' }]);
    });

    it('keeps writing after a short write until the payload is complete (#2776)', () => {
      // A pipe that accepts at most one pipe-buffer per call: exactly the
      // CI failure mode where a single fs.writeSync dropped the tail.
      const MAX_CHUNK = 8 * 1024;
      const chunks: string[] = [];
      let calls = 0;
      writeCapturedOutput(BIG_STDOUT, '', {
        writeSync: (fd, buffer, offset, length) => {
          calls += 1;
          const written = Math.min(length, MAX_CHUNK);
          chunks.push(buffer.subarray(offset, offset + written).toString());
          return written;
        },
        stdoutFd: 1,
        stderrFd: 2,
      });
      expect(calls).toBeGreaterThan(1);
      const joined = chunks.join('');
      expect(joined).toBe(BIG_STDOUT);
      expect(joined.endsWith(CARGO_TAIL)).toBe(true);
    });

    it('retries once on EAGAIN and still writes every byte (#2776)', () => {
      const sleeps: number[] = [];
      const written: string[] = [];
      let first = true;
      writeCapturedOutput('hello cargo\n', '', {
        writeSync: (fd, buffer, offset, length) => {
          if (first) {
            first = false;
            throw Object.assign(new Error('resource temporarily unavailable'), {
              code: 'EAGAIN',
            });
          }
          written.push(buffer.subarray(offset, offset + length).toString());
          return length;
        },
        sleepMs: (ms) => sleeps.push(ms),
        stdoutFd: 1,
        stderrFd: 2,
      });
      expect(written.join('')).toBe('hello cargo\n');
      expect(sleeps).toHaveLength(1);
    });

    it('throws instead of spinning forever when the fd takes nothing', () => {
      expect(() =>
        writeCapturedOutput('x', '', {
          writeSync: () => 0,
          sleepMs: () => {},
          stdoutFd: 1,
          stderrFd: 2,
        }),
      ).toThrow(/no progress/);
    });
  });

  describe('piped-output acceptance check (#2776)', () => {
    it('survives process.exit with >64 KB piped stdout and a deliberate failure', () => {
      // Real production path: a child process writes the captured cargo
      // output with writeCapturedOutput, then exits 101 like a failing
      // cargo test run, while stdout is an OS pipe (as in GitHub Actions).
      const tail =
        'failures:\n    big_suite::the_failing_test\ntest result: FAILED. 0 passed; 1 failed\n';
      const driver = `
        const { writeCapturedOutput } = require(${JSON.stringify(RUNNER_PATH)});
        const tail = 'failures:\\n    big_suite::the_failing_test\\ntest result: FAILED. 0 passed; 1 failed\\n';
        writeCapturedOutput('x'.repeat(200_000) + tail, 'captured stderr tail\\n');
        process.exit(101);
      `;
      const child = spawnSync(process.execPath, ['-e', driver], {
        encoding: 'utf8',
        maxBuffer: 16 * 1024 * 1024,
      });
      expect(child.status).toBe(101);
      expect(child.stdout.length).toBeGreaterThan(64 * 1024);
      // The whole payload must be there, tail included — the #2776 symptom
      // was stdout ending mid-line with no `failures:` section.
      expect(child.stdout.endsWith(tail)).toBe(true);
      expect(child.stderr).toContain('captured stderr tail');
    });
  });
});

describe('rust-tests-sequential feature gating', () => {
  const FEATURE_MAP = {
    default: ['gui', 'workspace-str-replace'],
    gui: ['dep:tauri'],
    'workspace-str-replace': [],
    'workspace-edit-file': [],
  };
  const TEST_TARGETS = [
    { name: 'e2e_control_loopback_serve_tests', required_features: ['gui'] },
    { name: 'e2e_control_token_tests', required_features: ['gui'] },
    { name: 'e2e_window_resize_tests', required_features: ['gui'] },
    { name: 'compaction_intent_ledger_tests' },
  ];

  it('gates gui-only targets in headless profiles', () => {
    const gated = featureGatedTargets(
      ['--no-default-features', '--features', 'workspace-edit-file'],
      TEST_TARGETS,
      FEATURE_MAP,
    );
    expect(gated.map((entry) => entry.name)).toEqual([
      'e2e_control_loopback_serve_tests',
      'e2e_control_token_tests',
      'e2e_window_resize_tests',
    ]);
  });

  it('keeps every target in the default profile', () => {
    expect(featureGatedTargets([], TEST_TARGETS, FEATURE_MAP)).toEqual([]);
  });

  it('keeps every target when gui is requested explicitly', () => {
    expect(
      featureGatedTargets(
        ['--no-default-features', '--features=gui,workspace-edit-file'],
        TEST_TARGETS,
        FEATURE_MAP,
      ),
    ).toEqual([]);
  });

  it('keeps every target with --all-features', () => {
    expect(
      featureGatedTargets(['--all-features'], TEST_TARGETS, FEATURE_MAP),
    ).toEqual([]);
  });

  it('reads the enabled feature set from the passthrough args', () => {
    expect(
      [
        ...enabledFeatureSet(
          ['--no-default-features', '--features', 'workspace-edit-file'],
          FEATURE_MAP,
        ),
      ].sort(),
    ).toEqual(['workspace-edit-file']);
    expect([...enabledFeatureSet([], FEATURE_MAP)].sort()).toEqual([
      'gui',
      'workspace-str-replace',
    ]);
  });
});
describe('rust-tests-sequential per-target timeout (#3812)', () => {
  describe('targetTimeoutMs', () => {
    it('defaults to 20 minutes when the env override is missing', () => {
      expect(targetTimeoutMs({})).toBe(DEFAULT_TARGET_TIMEOUT_MS);
      expect(DEFAULT_TARGET_TIMEOUT_MS).toBe(1_200_000);
    });

    it('honors a valid RUST_TEST_TARGET_TIMEOUT_MS override', () => {
      expect(targetTimeoutMs({ RUST_TEST_TARGET_TIMEOUT_MS: '1500' })).toBe(
        1500,
      );
    });

    it('falls back to the default for invalid, zero, or negative values', () => {
      expect(targetTimeoutMs({ RUST_TEST_TARGET_TIMEOUT_MS: 'abc' })).toBe(
        DEFAULT_TARGET_TIMEOUT_MS,
      );
      expect(targetTimeoutMs({ RUST_TEST_TARGET_TIMEOUT_MS: '' })).toBe(
        DEFAULT_TARGET_TIMEOUT_MS,
      );
      expect(targetTimeoutMs({ RUST_TEST_TARGET_TIMEOUT_MS: '0' })).toBe(
        DEFAULT_TARGET_TIMEOUT_MS,
      );
      expect(targetTimeoutMs({ RUST_TEST_TARGET_TIMEOUT_MS: '-5' })).toBe(
        DEFAULT_TARGET_TIMEOUT_MS,
      );
    });
  });

  describe('cargoLabel', () => {
    it('names the --test target', () => {
      expect(
        cargoLabel(['--test', 'persistence_query_tests', '--profile', 'ci']),
      ).toBe('persistence_query_tests');
    });

    it('names the lib step and falls back to the joined args', () => {
      expect(cargoLabel(['--lib', '--profile', 'ci'])).toBe('lib');
      expect(cargoLabel(['-p', 'llm-client', '--lib'])).toBe('lib');
      expect(cargoLabel(['--profile', 'ci'])).toBe('--profile ci');
    });
  });

  describe('runCargoTest ETIMEDOUT handling', () => {
    const timedOut = (): { status: number; output: string } =>
      runCargoTest(['--test', 'hangy'], {
        spawnSync: () => ({
          status: null,
          stdout: 'partial cargo stdout\n',
          stderr: 'partial cargo stderr\n',
          error: Object.assign(new Error('spawnSync ETIMEDOUT'), {
            code: 'ETIMEDOUT',
          }),
        }),
        writeCapturedOutput: () => {},
        log: () => {},
        timeoutMs: 1000,
      });

    it('flushes captured output, logs TIMED OUT naming the target, and fails non-zero', () => {
      const flushed: Array<[string, string]> = [];
      const logs: string[] = [];
      const result = runCargoTest(['--test', 'hangy'], {
        spawnSync: () => ({
          status: null,
          pid: 424242,
          stdout: 'partial cargo stdout\n',
          stderr: 'partial cargo stderr\n',
          error: Object.assign(new Error('spawnSync ETIMEDOUT'), {
            code: 'ETIMEDOUT',
          }),
        }),
        writeCapturedOutput: (stdout, stderr) => flushed.push([stdout, stderr]),
        log: (message) => logs.push(message),
        timeoutMs: 1000,
      });
      expect(flushed).toEqual([
        ['partial cargo stdout\n', 'partial cargo stderr\n'],
      ]);
      expect(logs).toHaveLength(1);
      expect(logs[0]).toContain(
        '[rust-test-sequential] TIMED OUT after 1s on hangy',
      );
      expect(result.status).toBe(1);
      expect(result.output).toContain('partial cargo stdout');
    });

    it('is not retryable: the timeout output never looks like a transient exec lock', () => {
      expect(isTransientWindowsExecFailure(timedOut().output)).toBe(false);
      // And the retry wrapper therefore stops after a single attempt.
      let calls = 0;
      const status = runCargoTestWithRetries(['--test', 'hangy'], 'hangy', {
        runCargoTest: () => {
          calls += 1;
          return timedOut();
        },
        maxAttempts: MAX_ATTEMPTS_WINDOWS,
      });
      expect(calls).toBe(1);
      expect(status).toBe(1);
    });

    it('does not retry a timeout whose flushed output contains an exec-lock phrase (#3812 G1.2)', () => {
      // A hung Windows target can print `os error 32` before blocking; the
      // output regex alone would retry the 20-minute hang four more times.
      let calls = 0;
      const status = runCargoTestWithRetries(['--test', 'hangy'], 'hangy', {
        runCargoTest: () => {
          calls += 1;
          return {
            status: 1,
            timedOut: true,
            output:
              'error: os error 32: the process cannot access the file\n' +
              'TIMED OUT after 1200000ms on hangy',
          };
        },
        maxAttempts: MAX_ATTEMPTS_WINDOWS,
      });
      expect(calls).toBe(1);
      expect(status).toBe(1);
    });

    it('passes timeout and killSignal to spawnSync, defaulting from env', () => {
      const saved = process.env.RUST_TEST_TARGET_TIMEOUT_MS;
      delete process.env.RUST_TEST_TARGET_TIMEOUT_MS;
      let captured: Record<string, unknown> = {};
      try {
        runCargoTest(['--lib'], {
          spawnSync: (_cmd, _args, opts) => {
            captured = opts;
            return { status: 0, stdout: '', stderr: '' };
          },
        });
        expect(captured.timeout).toBe(DEFAULT_TARGET_TIMEOUT_MS);
        expect(captured.killSignal).toBe('SIGKILL');
        // #3812 G1.1: process-group kill is POSIX-only; on Windows
        // DETACHED_PROCESS would only cut the child off from its console.
        expect(captured.detached).toBe(process.platform !== 'win32');
      } finally {
        if (saved !== undefined) {
          process.env.RUST_TEST_TARGET_TIMEOUT_MS = saved;
        }
      }
    });

    it('honors the env override in the spawn options', () => {
      const saved = process.env.RUST_TEST_TARGET_TIMEOUT_MS;
      process.env.RUST_TEST_TARGET_TIMEOUT_MS = '1500';
      let captured: Record<string, unknown> = {};
      try {
        runCargoTest(['--lib'], {
          spawnSync: (_cmd, _args, opts) => {
            captured = opts;
            return { status: 0, stdout: '', stderr: '' };
          },
        });
        expect(captured.timeout).toBe(1500);
      } finally {
        if (saved === undefined) {
          delete process.env.RUST_TEST_TARGET_TIMEOUT_MS;
        } else {
          process.env.RUST_TEST_TARGET_TIMEOUT_MS = saved;
        }
      }
    });
  });
});
