#!/usr/bin/env node
/**
 * Deterministic local preflight for worker-loop PRs.
 * Inspects `git diff --name-only <base>...HEAD` and runs only matching checks.
 *
 * Usage:
 *   pnpm worker:preflight
 *   pnpm worker:preflight -- --base origin/dev/0.9.x
 *   pnpm worker:preflight -- --dry-run
 *   pnpm worker:preflight -- --files src/a.ts src-tauri/src/lib.rs
 *
 * Never invokes raw `cargo`; Rust goes through `pnpm rust:*`.
 */
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

/** Shared runtime paths that need broader rust:test coverage (issue #3491). */
const SHARED_RUST_PREFIXES = [
  'src-tauri/src/agent/',
  'src-tauri/src/session_manager/',
  'src-tauri/src/mcp/',
  'src-tauri/src/services/agent_service/',
  'src-tauri/src/llm/',
  'src-tauri/src/executor/',
];

const SHARED_RUST_NAME_HINTS = [
  'compact',
  'compaction',
  'executor',
  'concurrency',
  'mcp',
];

const SHARED_LIB_FILTERS = ['agent::', 'session_manager::', 'mcp::'];

const LOOP_SKILL_DIRS = [
  '.agents/skills/loop-shared/',
  '.agents/skills/worker-loop/',
  '.agents/skills/gatekeeper-loop/',
  '.agents/skills/producer-loop/',
];

const PRETTIER_DOC_EXT = new Set([
  '.md',
  '.mdx',
  '.json',
  '.yml',
  '.yaml',
  '.css',
  '.scss',
  '.html',
]);

const TS_EXT = new Set(['.ts', '.tsx', '.js', '.jsx', '.mjs', '.cjs']);

/**
 * @param {string} file
 * @returns {string}
 */
export function normalizeRepoPath(file) {
  return String(file).replace(/\\/g, '/').replace(/^\.\//, '');
}

/**
 * Cross-platform Python binary: Windows installers expose `python`, POSIX usually `python3`.
 * @param {string} [platform]
 * @returns {string}
 */
export function resolvePython(platform = process.platform) {
  return platform === 'win32' ? 'python' : 'python3';
}

/**
 * Keep paths that still exist on disk (deleted diff entries fail `prettier --check`).
 * @param {string[]} files
 * @param {(rel: string) => boolean} [exists]
 */
export function filterExisting(
  files,
  exists = (rel) => fs.existsSync(path.join(ROOT, rel)),
) {
  return files.filter((file) => exists(normalizeRepoPath(file)));
}

/**
 * @param {string[]} files
 */
export function classifyFiles(files) {
  const normalized = files.map(normalizeRepoPath).filter(Boolean);
  const classes = {
    frontend: false,
    locales: false,
    docsOrConfig: false,
    bundledSkills: false,
    rust: false,
    rustShared: false,
    loopSkills: false,
    docsUserFiles: /** @type {string[]} */ ([]),
    prettierFiles: /** @type {string[]} */ ([]),
    tsPrettierFiles: /** @type {string[]} */ ([]),
  };

  for (const file of normalized) {
    const ext = path.posix.extname(file).toLowerCase();

    if (file.startsWith('src/locales/') || file.includes('/locales/')) {
      classes.locales = true;
    }
    if (file.startsWith('src/') && !file.startsWith('src/locales/')) {
      classes.frontend = true;
      if (TS_EXT.has(ext)) classes.tsPrettierFiles.push(file);
    }
    if (file.startsWith('src-tauri/bundled_skills/')) {
      classes.bundledSkills = true;
    } else if (file.startsWith('src-tauri/')) {
      classes.rust = true;
      if (isSharedRustPath(file)) classes.rustShared = true;
    }
    if (LOOP_SKILL_DIRS.some((dir) => file.startsWith(dir))) {
      classes.loopSkills = true;
    }
    if (
      PRETTIER_DOC_EXT.has(ext) ||
      file === 'package.json' ||
      file === '.prettierrc' ||
      file.startsWith('.github/')
    ) {
      classes.docsOrConfig = true;
      classes.prettierFiles.push(file);
    }
    if (file.startsWith('docs/user/') && ext === '.md') {
      classes.docsUserFiles.push(file);
    }
  }

  return classes;
}

/**
 * @param {string} file
 */
export function isSharedRustPath(file) {
  const n = normalizeRepoPath(file);
  if (!n.startsWith('src-tauri/')) return false;
  if (SHARED_RUST_PREFIXES.some((p) => n.startsWith(p))) return true;
  const base = path.posix.basename(n).toLowerCase();
  return SHARED_RUST_NAME_HINTS.some((hint) => base.includes(hint));
}

/**
 * Build the ordered list of local checks for a classified diff.
 * Each check is `{ id, runner, argv }`:
 * - runner `pnpm`: argv is passed to `pnpm`
 * - runner `python`: argv is passed to `resolvePython()` directly (not via pnpm exec)
 *
 * @param {ReturnType<typeof classifyFiles>} classes
 * @param {{ platform?: string, exists?: (rel: string) => boolean }} [opts]
 * @returns {{ id: string, runner: 'pnpm' | 'python', argv: string[] }[]}
 */
export function planChecks(classes, opts = {}) {
  const platform = opts.platform ?? process.platform;
  const exists = opts.exists;
  /** @type {{ id: string, runner: 'pnpm' | 'python', argv: string[] }[]} */
  const checks = [];

  const tsPrettier = filterExisting(classes.tsPrettierFiles, exists);
  const docsPrettier = filterExisting(
    classes.prettierFiles.filter((f) => !classes.tsPrettierFiles.includes(f)),
    exists,
  );

  if (classes.frontend) {
    checks.push({ id: 'lint', runner: 'pnpm', argv: ['lint'] });
    checks.push({
      id: 'tsc',
      runner: 'pnpm',
      argv: ['exec', 'tsc', '--noEmit'],
    });
    if (tsPrettier.length) {
      checks.push({
        id: 'prettier-ts',
        runner: 'pnpm',
        argv: ['exec', 'prettier', '--check', ...tsPrettier],
      });
    }
  }

  if (classes.docsOrConfig && docsPrettier.length) {
    checks.push({
      id: 'prettier-docs',
      runner: 'pnpm',
      argv: ['exec', 'prettier', '--check', ...docsPrettier],
    });
  }

  const docsFlanking = filterExisting(classes.docsUserFiles, exists);
  if (docsFlanking.length) {
    checks.push({
      id: 'docs-flanking',
      runner: 'pnpm',
      argv: [
        'exec',
        'node',
        'scripts/check-docs-flanking.mjs',
        ...docsFlanking,
      ],
    });
  }

  if (classes.locales) {
    checks.push({ id: 'i18n-audit', runner: 'pnpm', argv: ['i18n:audit'] });
  }

  if (classes.bundledSkills) {
    checks.push({ id: 'skills-audit', runner: 'pnpm', argv: ['skills:audit'] });
    checks.push({
      id: 'skills-mirror',
      runner: 'pnpm',
      argv: ['skills:mirror:check'],
    });
  }

  if (classes.rust) {
    checks.push({ id: 'rust-fmt', runner: 'pnpm', argv: ['rust:fmt:check'] });
    if (classes.rustShared) {
      // One filter per check: cargo accepts a single TESTNAME before `--`.
      for (const filter of SHARED_LIB_FILTERS) {
        const slug = filter.replace(/:+$/g, '').replace(/:/g, '-');
        checks.push({
          id: `rust-test-lib-${slug}`,
          runner: 'pnpm',
          argv: ['rust:test', '--lib', filter],
        });
      }
      // integration_tests is Linux/macOS-only (run-rust-tests-sequential.cjs:44-50).
      if (platform !== 'win32') {
        checks.push({
          id: 'rust-test-integration-gate',
          runner: 'pnpm',
          argv: [
            'rust:test',
            '--test',
            'integration_tests',
            'concurrency_gate',
          ],
        });
      }
    } else {
      checks.push({
        id: 'rust-test-lib',
        runner: 'pnpm',
        argv: ['rust:test', '--lib'],
      });
    }
  }

  if (classes.loopSkills) {
    for (const suite of [
      'loop-shared',
      'worker-loop',
      'gatekeeper-loop',
      'producer-loop',
    ]) {
      checks.push({
        id: `loop-${suite}`,
        runner: 'python',
        argv: [
          '-m',
          'unittest',
          'discover',
          '-s',
          `.agents/skills/${suite}/scripts`,
          '-p',
          'test_*.py',
        ],
      });
    }
  }

  return checks;
}

/**
 * @param {string[]} argv
 */
export function parseArgs(argv) {
  /** @type {{ base: string | null, dryRun: boolean, files: string[] | null, help?: boolean }} */
  const out = { base: null, dryRun: false, files: null };
  const files = [];
  let i = 0;
  while (i < argv.length) {
    const arg = argv[i];
    if (arg === '--base') {
      out.base = argv[++i] ?? null;
    } else if (arg === '--dry-run') {
      out.dryRun = true;
    } else if (arg === '--files') {
      i += 1;
      while (i < argv.length && !argv[i].startsWith('--')) {
        files.push(argv[i++]);
      }
      continue;
    } else if (arg === '--help' || arg === '-h') {
      out.help = true;
    } else if (!arg.startsWith('-')) {
      files.push(arg);
    }
    i += 1;
  }
  if (files.length) out.files = files;
  return out;
}

/**
 * List merge commits in `<base>..HEAD` (two-dot, matching gatekeeper-loop).
 * @param {string} base
 * @returns {string[]}
 */
export function listMergeCommits(base) {
  const result = spawnSync('git', ['rev-list', '--merges', `${base}..HEAD`], {
    cwd: ROOT,
    encoding: 'utf8',
    shell: false,
  });
  if (result.status !== 0) {
    const err = (result.stderr || result.stdout || '').trim();
    throw new Error(
      `git rev-list --merges ${base}..HEAD failed (exit ${result.status}): ${err}`,
    );
  }
  return result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

/**
 * List tracked files with uncommitted modifications (staged or unstaged).
 * @returns {string[]}
 */
export function listDirtyTrackedFiles() {
  const result = spawnSync(
    'git',
    ['status', '--porcelain', '--untracked-files=no'],
    {
      cwd: ROOT,
      encoding: 'utf8',
      shell: false,
    },
  );
  if (result.status !== 0) return [];
  return result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

/**
 * @param {string} base
 * @returns {string[]}
 */
export function listChangedFiles(base) {
  const result = spawnSync('git', ['diff', '--name-only', `${base}...HEAD`], {
    cwd: ROOT,
    encoding: 'utf8',
    shell: false,
  });
  if (result.status !== 0) {
    const err = (result.stderr || result.stdout || '').trim();
    throw new Error(
      `git diff --name-only ${base}...HEAD failed (exit ${result.status}): ${err}`,
    );
  }
  return result.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean);
}

/**
 * Resolve default base: origin/<current upstream base> via loop_base when possible.
 */
export function defaultBase(platform = process.platform) {
  const show = spawnSync(
    resolvePython(platform),
    ['.agents/skills/loop-shared/scripts/loop_base.py', 'show'],
    { cwd: ROOT, encoding: 'utf8', shell: false },
  );
  if (show.status === 0) {
    const name = show.stdout.trim();
    if (name) return `origin/${name}`;
  }
  return 'origin/dev/0.9.x';
}

/**
 * @param {string[]} pnpmArgv
 */
export function runPnpm(pnpmArgv) {
  const isWin = process.platform === 'win32';
  const cmd = isWin ? 'pnpm.cmd' : 'pnpm';
  const result = spawnSync(cmd, pnpmArgv, {
    cwd: ROOT,
    stdio: 'inherit',
    shell: isWin,
    env: process.env,
  });
  if (result.error) throw result.error;
  return result.status ?? 1;
}

/**
 * @param {string[]} pythonArgv
 * @param {string} [platform]
 */
export function runPython(pythonArgv, platform = process.platform) {
  const result = spawnSync(resolvePython(platform), pythonArgv, {
    cwd: ROOT,
    stdio: 'inherit',
    shell: false,
    env: process.env,
  });
  if (result.error) throw result.error;
  return result.status ?? 1;
}

function printHelp() {
  console.log(`Usage: pnpm worker:preflight [-- --base <ref>] [--dry-run] [--files <paths...>]

Runs local checks matched to git changes vs <base>...HEAD.
Rust checks use pnpm rust:* only (never raw cargo).
`);
}

/**
 * @param {{ id: string, runner: 'pnpm' | 'python', argv: string[] }} check
 * @param {string} [platform]
 */
export function formatCheckCommand(check, platform = process.platform) {
  if (check.runner === 'python') {
    return [resolvePython(platform), ...check.argv].join(' ');
  }
  return ['pnpm', ...check.argv].join(' ');
}

/**
 * @param {string[]} argv
 * @param {{
 *   listFiles?: (base: string) => string[],
 *   listMergeCommits?: (base: string) => string[],
 *   listDirtyTrackedFiles?: () => string[],
 *   runCheck?: (check: { id: string, runner: 'pnpm' | 'python', argv: string[] }) => number,
 *   platform?: string,
 *   exists?: (rel: string) => boolean,
 * }} [deps]
 */
export function main(argv = process.argv.slice(2), deps = {}) {
  const args = parseArgs(argv);
  if (args.help) {
    printHelp();
    return 0;
  }

  const platform = deps.platform ?? process.platform;
  const base = args.base || defaultBase(platform);

  const checkMerges =
    deps.listMergeCommits ?? (args.files ? null : listMergeCommits);
  if (checkMerges) {
    const merges = checkMerges(base);
    if (merges.length) {
      console.error(
        `worker-preflight: branch contains ${merges.length} merge commit(s) vs ${base}: ${merges.join(', ')}`,
      );
      console.error(
        `worker-preflight: never merge the base into the branch; rebase onto ${base} instead.`,
      );
      return 1;
    }
  }

  const checkDirty =
    deps.listDirtyTrackedFiles ?? (args.files ? null : listDirtyTrackedFiles);
  if (checkDirty) {
    const dirty = checkDirty();
    if (dirty.length) {
      console.warn(
        `worker-preflight: warning: ${dirty.length} uncommitted tracked change(s) in working tree (git diff checks committed HEAD only).`,
      );
    }
  }

  const files =
    args.files ??
    (deps.listFiles ? deps.listFiles(base) : listChangedFiles(base));

  if (!files.length) {
    console.log(`worker-preflight: no changes vs ${base}; nothing to run.`);
    return 0;
  }

  const classes = classifyFiles(files);
  const checks = planChecks(classes, {
    platform,
    exists: deps.exists,
  });

  console.log(`worker-preflight: base=${base} files=${files.length}`);
  for (const file of files) console.log(`  - ${file}`);

  if (!checks.length) {
    console.log('worker-preflight: no matching checks for this diff.');
    return 0;
  }

  for (const check of checks) {
    const display = formatCheckCommand(check, platform);
    if (args.dryRun) {
      console.log(`[dry-run] ${check.id}: ${display}`);
      continue;
    }
    console.log(`\n==> ${check.id}: ${display}`);
    const status = deps.runCheck
      ? deps.runCheck(check)
      : check.runner === 'python'
        ? runPython(check.argv, platform)
        : runPnpm(check.argv);
    if (status !== 0) {
      console.error(`worker-preflight: ${check.id} failed (exit ${status})`);
      return status;
    }
  }

  console.log(
    args.dryRun
      ? '\nworker-preflight: dry-run complete.'
      : '\nworker-preflight: all matching checks passed.',
  );
  return 0;
}

const isDirect =
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirect) {
  try {
    process.exitCode = main();
  } catch (error) {
    console.error(
      `worker-preflight: ${error instanceof Error ? error.message : error}`,
    );
    process.exitCode = 1;
  }
}
