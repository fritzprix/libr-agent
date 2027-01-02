#!/usr/bin/env node
/**
 * Run each Cargo integration test target one binary at a time.
 *
 * `cargo test --tests` compiles/links every `tests/*.rs` target in one graph.
 * LibrAgent test binaries are ~600MB+ (Tauri/WebKit). Linking even two at once
 * exhausts a 32GB machine. This runner never passes bare `--tests`.
 *
 * Usage:
 *   node scripts/run-rust-tests-sequential.cjs --profile ci-test
 *   node scripts/run-rust-tests-sequential.cjs --profile ci-test --test workspace_shell_tests
 *   pnpm rust:test
 */

const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ROOT = path.join(__dirname, '..');
const TESTS_DIR = path.join(ROOT, 'src-tauri', 'tests');
const RUNNER = path.join(__dirname, 'run-rust-command.cjs');
// Workspace member crates whose unit tests run after the app's `--lib` step.
const WORKSPACE_TEST_CRATES = ['llm-client'];

function hasFlag(args, flagNames) {
  return args.some((arg) => {
    if (flagNames.includes(arg)) {
      return true;
    }
    return flagNames.some((flag) => arg.startsWith(`${flag}=`));
  });
}

function listIntegrationTestTargets() {
  return fs
    .readdirSync(TESTS_DIR)
    .filter((name) => name.endsWith('.rs'))
    .filter((name) => fs.statSync(path.join(TESTS_DIR, name)).isFile())
    .map((name) => name.slice(0, -3))
    .filter((name) => name !== 'common')
    .sort();
}

function shouldSkipTarget(name) {
  // Monolith harness is Linux/macOS-only (see tests/integration_tests.rs).
  if (process.platform === 'win32' && name === 'integration_tests') {
    return true;
  }
  return false;
}

/** Feature names enabled by the passthrough args, per cargo metadata's map. */
function enabledFeatureSet(passthrough, featureMap) {
  if (hasFlag(passthrough, ['--all-features'])) {
    return new Set(Object.keys(featureMap));
  }
  const noDefault = hasFlag(passthrough, ['--no-default-features']);
  const enabled = new Set(noDefault ? [] : (featureMap.default ?? []));
  for (let i = 0; i < passthrough.length; i += 1) {
    const arg = passthrough[i];
    const values = [];
    if (arg === '--features') {
      if (passthrough[i + 1]) {
        values.push(passthrough[i + 1]);
      }
    } else if (arg.startsWith('--features=')) {
      values.push(arg.slice('--features='.length));
    }
    for (const value of values) {
      for (const feature of value.split(',')) {
        if (feature) {
          enabled.add(feature);
        }
      }
    }
  }
  return enabled;
}

/**
 * Cargo refuses `--test <name>` for targets whose `required-features` are not
 * enabled, so the fan-out has to skip them up front. Headless test profiles
 * (for example `--no-default-features --features workspace-edit-file`) run
 * without `gui`, which gates the e2e control plane tests (#3405).
 */
function featureGatedTargets(passthrough, cargoTestTargets, featureMap) {
  const enabled = enabledFeatureSet(passthrough, featureMap);
  return cargoTestTargets
    .map((target) => ({
      name: target.name,
      // cargo metadata spells this key with a hyphen.
      required: target['required-features'] ?? target.required_features ?? [],
    }))
    .filter(
      (target) =>
        target.required.length > 0 &&
        !target.required.every((feature) => enabled.has(feature)),
    );
}

function loadCargoPackageMetadata() {
  const result = spawnSync(
    'cargo',
    ['metadata', '--no-deps', '--format-version', '1'],
    // The Rust workspace lives in src-tauri/, not at the repo root.
    { cwd: path.join(ROOT, 'src-tauri'), encoding: 'utf8' },
  );
  if (result.status !== 0 || !result.stdout) {
    return null;
  }
  try {
    const meta = JSON.parse(result.stdout);
    const pkg = meta.packages.find((entry) => entry.name === 'libragent');
    if (!pkg) {
      return null;
    }
    return {
      features: pkg.features ?? {},
      // cargo metadata reports absolute src_path values.
      testTargets: (pkg.targets ?? []).filter(
        (target) =>
          (target.kind ?? []).includes('test') &&
          (target.src_path ?? '').startsWith(TESTS_DIR + path.sep),
      ),
    };
  } catch {
    return null;
  }
}

function sleepMs(ms) {
  spawnSync(
    process.execPath,
    [
      '-e',
      `Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ${ms})`,
    ],
    {
      stdio: 'ignore',
    },
  );
}

/** Freshly linked ~30MB test exes are sometimes locked by Windows Defender (os error 5). */
function isTransientWindowsExecFailure(output) {
  return /never executed|os error 5|Access is denied|액세스가 거부/i.test(
    output,
  );
}

/** Backoff between EAGAIN retries while a full non-blocking pipe drains. */
const EAGAIN_RETRY_DELAY_MS = 10;

/**
 * Per-target hang guard (#3812). A single blocked test target (the macOS
 * keychain GUI prompt on `persistence_query_tests`, #3803) used to stall the
 * whole runner for GitHub Actions' 6h default.
 *
 * 20 min per target (#3820): the first 10-min default sat right on the
 * slowest real target — the Windows `--lib` target measures ~602 s in a
 * green run (run 52063995545) and failed deterministically at 600 s.
 * 20 min keeps ~2x headroom there while the 90-min step cap and 120-min
 * job cap in ci.yml remain the true hang bounds.
 */
const DEFAULT_TARGET_TIMEOUT_MS = 1_200_000;

/** Reads `RUST_TEST_TARGET_TIMEOUT_MS`; falls back to the default when invalid. */
function targetTimeoutMs(env = process.env) {
  const raw = Number(env.RUST_TEST_TARGET_TIMEOUT_MS);
  return Number.isFinite(raw) && raw > 0 ? raw : DEFAULT_TARGET_TIMEOUT_MS;
}

/** Human-readable target name for log lines (`--test x` -> `x`, `--lib` -> `lib`). */
function cargoLabel(cargoArgs) {
  const i = cargoArgs.indexOf('--test');
  if (i !== -1 && cargoArgs[i + 1]) {
    return cargoArgs[i + 1];
  }
  if (cargoArgs.includes('--lib')) {
    return 'lib';
  }
  return cargoArgs.join(' ');
}

/**
 * Push one captured stream fully onto its fd.
 *
 * Two truncation mechanisms had to die (#2776):
 * - `process.stdout.write` is async on a pipe; `process.exit` right after
 *   drops Node's userspace tail. Synchronous `fs.writeSync` avoids that.
 * - `fs.writeSync` performs a single write call, which a pipe may accept
 *   only partially; the remainder of the payload must be written in a loop
 *   until the fd has taken every byte. A non-blocking pipe reports EAGAIN
 *   instead, so retry after a short backoff.
 */
function writeAllSync(writeSync, fd, text, sleep) {
  if (!text) {
    return;
  }
  const buffer = Buffer.from(text);
  let offset = 0;
  while (offset < buffer.length) {
    let written;
    try {
      // position=null: append at the fd's current offset, never seek.
      written = writeSync(fd, buffer, offset, buffer.length - offset, null);
    } catch (err) {
      if (err && err.code === 'EAGAIN') {
        sleep(EAGAIN_RETRY_DELAY_MS);
        continue;
      }
      throw err;
    }
    if (typeof written !== 'number' || written <= 0) {
      throw new Error(
        `[rust-test-sequential] write to fd ${fd} made no progress at offset ${offset}`,
      );
    }
    offset += written;
  }
}

function writeCapturedOutput(stdout, stderr, deps = {}) {
  const writeSync = deps.writeSync ?? fs.writeSync;
  const stdoutFd = deps.stdoutFd ?? process.stdout.fd;
  const stderrFd = deps.stderrFd ?? process.stderr.fd;
  const sleep = deps.sleepMs ?? sleepMs;
  writeAllSync(writeSync, stdoutFd, stdout, sleep);
  writeAllSync(writeSync, stderrFd, stderr, sleep);
}

function runCargoTest(cargoArgs, deps = {}) {
  const spawn = deps.spawnSync ?? spawnSync;
  const write = deps.writeCapturedOutput ?? writeCapturedOutput;
  const log = deps.log ?? ((message) => console.error(message));
  const env = { ...process.env };
  if (!env.CARGO_BUILD_JOBS) {
    env.CARGO_BUILD_JOBS = '1';
  }
  // Defense in depth (#3803 G4.1): file-backed SQLite tests resolve their
  // SQLCipher key via `resolve_db_key()`, which prefers LIBRAGENT_DB_KEY
  // over the host OS keychain. Without a fallback, an un-isolated test
  // would hang a headless macOS runner on an interactive keychain prompt
  // (the Test (macos-15) hang the owner diagnosed on 2026-12-27). CI-only:
  // local runs keep the real keychain behaviour. Tests that exercise
  // missing/wrong keys override the env explicitly and stay unaffected.
  if (env.CI && !env.LIBRAGENT_DB_KEY) {
    env.LIBRAGENT_DB_KEY = '0123456789abcdef'.repeat(4);
  }
  const timeoutMs = deps.timeoutMs ?? targetTimeoutMs(env);
  const result = spawn(process.execPath, [RUNNER, 'test', ...cargoArgs], {
    cwd: ROOT,
    encoding: 'utf8',
    stdio: ['inherit', 'pipe', 'pipe'],
    // A target's full output (compile warnings, vendored openssl/nasm build
    // logs, verbose test runs) can exceed Node's 1 MiB spawnSync default;
    // exceeding it kills the child and surfaces as ENOBUFS instead of the
    // test result (#3803 Test windows-latest). 64 MiB per stream is cheap
    // next to the link memory this runner exists to save.
    maxBuffer: 64 * 1024 * 1024,
    env,
    // Hang guard (#3812): on POSIX `detached` makes the child a
    // process-group leader so an ETIMEDOUT can SIGKILL the whole tree below
    // (run-rust-command.cjs spawns cargo with inherited stdio; an orphaned
    // cargo would keep the CI output pipe open and stall the step anyway).
    // Windows has no process-group kill, and DETACHED_PROCESS would only cut
    // the child off from the inherited console/stdin, so skip it there.
    detached: process.platform !== 'win32',
    timeout: timeoutMs,
    killSignal: 'SIGKILL',
  });
  if (result.error && result.error.code === 'ETIMEDOUT') {
    // POSIX: kill the whole process group — the direct child is already
    // dead, but the grandchild cargo holds the inherited output pipes.
    if (result.pid && process.platform !== 'win32') {
      try {
        process.kill(-result.pid, 'SIGKILL');
      } catch {
        // Group already gone (or unsupported): the flush below still works.
      }
    }
    // Flush whatever was captured so the hang stays diagnosable, name the
    // target, and fail without retrying: a timeout is never the transient
    // Windows exec lock that `runCargoTestWithRetries` retries on.
    write(result.stdout ?? '', result.stderr ?? '');
    log(
      `[rust-test-sequential] TIMED OUT after ${Math.round(
        timeoutMs / 1000,
      )}s on ${cargoLabel(cargoArgs)}; failing without retry`,
    );
    return {
      status: 1,
      timedOut: true,
      output: `${result.stdout ?? ''}${result.stderr ?? ''}TIMED OUT after ${timeoutMs}ms on ${cargoLabel(cargoArgs)}`,
    };
  }
  if (result.error) {
    console.error(result.error.message);
    // Keep whatever was captured before the failure so it stays diagnosable.
    writeCapturedOutput(result.stdout ?? '', result.stderr ?? '');
    return {
      status: 1,
      output: `${result.stdout ?? ''}${result.stderr ?? ''}${result.error.message}`,
    };
  }
  const stdout = result.stdout ?? '';
  const stderr = result.stderr ?? '';
  writeCapturedOutput(stdout, stderr);
  return {
    status: result.status ?? 1,
    output: `${stdout}${stderr}`,
  };
}

/** Windows only: Defender may lock a freshly linked test exe for a few seconds. */
const MAX_ATTEMPTS_WINDOWS = 5;
/** Linear backoff base: attempt N waits N * RETRY_BASE_DELAY_MS before retry N+1. */
const RETRY_BASE_DELAY_MS = 2000;

function maxAttemptsFor(platform) {
  return platform === 'win32' ? MAX_ATTEMPTS_WINDOWS : 1;
}

/**
 * Retry a transient Windows exec-lock failure with linear backoff.
 * `deps` exists for tests (inject `runCargoTest`/`sleepMs`/`maxAttempts`);
 * the CLI path always uses the defaults.
 */
function runCargoTestWithRetries(cargoArgs, targetLabel, deps = {}) {
  const run = deps.runCargoTest ?? runCargoTest;
  const sleep = deps.sleepMs ?? sleepMs;
  const maxAttempts = deps.maxAttempts ?? maxAttemptsFor(process.platform);
  let last = { status: 1, output: '' };
  for (let attempt = 1; attempt <= maxAttempts; attempt += 1) {
    last = run(cargoArgs);
    if (last.status === 0) {
      return 0;
    }
    // A timed-out target is never the transient Windows exec lock, even if
    // its flushed output happens to contain an exec-lock phrase (#3812 G1.2).
    const canRetry =
      attempt < maxAttempts &&
      !last.timedOut &&
      isTransientWindowsExecFailure(last.output);
    if (!canRetry) {
      return last.status;
    }
    const delayMs = attempt * RETRY_BASE_DELAY_MS;
    console.error(
      `[rust-test-sequential] Transient Windows exec lock for ${targetLabel}; retry ${attempt}/${maxAttempts - 1} after ${delayMs / 1000}s...`,
    );
    sleep(delayMs);
  }
  return last.status;
}

function main() {
  const passthrough = process.argv.slice(2).filter((arg) => arg !== '--tests');

  // Single-target / explicit selection: do not fan out.
  if (
    hasFlag(passthrough, ['--test', '--bin', '--example', '--lib', '--doc'])
  ) {
    process.exit(runCargoTestWithRetries(passthrough, passthrough.join(' ')));
  }

  const metadata = loadCargoPackageMetadata();
  const gated = metadata
    ? featureGatedTargets(passthrough, metadata.testTargets, metadata.features)
    : [];
  const gatedNames = new Set(gated.map((entry) => entry.name));
  for (const entry of gated) {
    console.error(
      `[rust-test-sequential] skip ${entry.name} (requires features: ${entry.required.join(', ')})`,
    );
  }

  const targets = listIntegrationTestTargets().filter(
    (name) => !shouldSkipTarget(name) && !gatedNames.has(name),
  );

  if (targets.length === 0) {
    console.error('[rust-test-sequential] No integration test targets found.');
    process.exit(1);
  }

  // Workspace crates have none of the app's features, so a feature-specific
  // run (for example the edit-file one) leaves them out.
  const crates = hasFlag(passthrough, [
    '--features',
    '--no-default-features',
    '--all-features',
  ])
    ? []
    : WORKSPACE_TEST_CRATES;
  const leadSteps = 1 + crates.length;
  const totalSteps = targets.length + leadSteps;
  console.error(
    `[rust-test-sequential] ${totalSteps} targets (1 lib + ${crates.length} crate + ${targets.length} integration) — linking one binary at a time (avoids multi-target OOM)`,
  );

  console.error(`\n[rust-test-sequential] (1/${totalSteps}) --lib`);
  const libStatus = runCargoTestWithRetries(['--lib', ...passthrough], 'lib');
  if (libStatus !== 0) {
    console.error(`[rust-test-sequential] FAILED: lib (exit ${libStatus})`);
    process.exit(libStatus);
  }

  for (let i = 0; i < crates.length; i += 1) {
    const crate = crates[i];
    console.error(
      `\n[rust-test-sequential] (${i + 2}/${totalSteps}) -p ${crate} --lib`,
    );
    const status = runCargoTestWithRetries(
      ['-p', crate, '--lib', ...passthrough],
      crate,
    );
    if (status !== 0) {
      console.error(`[rust-test-sequential] FAILED: ${crate} (exit ${status})`);
      process.exit(status);
    }
  }

  for (let i = 0; i < targets.length; i += 1) {
    const target = targets[i];
    console.error(
      `\n[rust-test-sequential] (${i + leadSteps + 1}/${totalSteps}) --test ${target}`,
    );
    const status = runCargoTestWithRetries(
      ['--test', target, ...passthrough],
      target,
    );
    if (status !== 0) {
      console.error(
        `[rust-test-sequential] FAILED: ${target} (exit ${status})`,
      );
      console.error(
        `[rust-test-sequential] Stopping after first failure. Passed ${i + leadSteps}/${totalSteps} before fail.`,
      );
      process.exit(status);
    }
  }

  console.error(`\n[rust-test-sequential] All ${totalSteps} targets passed.`);
  process.exit(0);
}

if (require.main === module) {
  main();
}

module.exports = {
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
};
