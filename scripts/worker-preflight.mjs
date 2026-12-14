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
 * Each check is `{ id, argv }` where argv is passed to `pnpm`.
 *
 * @param {ReturnType<typeof classifyFiles>} classes
 * @returns {{ id: string, argv: string[] }[]}
 */
export function planChecks(classes) {
  /** @type {{ id: string, argv: string[] }[]} */
  const checks = [];

  if (classes.frontend) {
    checks.push({ id: 'lint', argv: ['lint'] });
    checks.push({ id: 'tsc', argv: ['exec', 'tsc', '--noEmit'] });
    if (classes.tsPrettierFiles.length) {
      checks.push({
        id: 'prettier-ts',
        argv: ['exec', 'prettier', '--check', ...classes.tsPrettierFiles],
      });
    }
  }

  if (classes.docsOrConfig && classes.prettierFiles.length) {
    // Avoid duplicating TS files already covered above.
    const docsOnly = classes.prettierFiles.filter(
      (f) => !classes.tsPrettierFiles.includes(f),
    );
    if (docsOnly.length) {
      checks.push({
        id: 'prettier-docs',
        argv: ['exec', 'prettier', '--check', ...docsOnly],
      });
    }
  }

  if (classes.locales) {
    checks.push({ id: 'i18n-audit', argv: ['i18n:audit'] });
  }

  if (classes.bundledSkills) {
    checks.push({ id: 'skills-audit', argv: ['skills:audit'] });
    checks.push({ id: 'skills-mirror', argv: ['skills:mirror:check'] });
  }

  if (classes.rust) {
    checks.push({ id: 'rust-fmt', argv: ['rust:fmt:check'] });
    if (classes.rustShared) {
      // Broader lib + known integration filters for shared runtime/MCP/executor.
      checks.push({
        id: 'rust-test-shared',
        argv: ['rust:test', '--lib', 'agent::', 'session_manager::', 'mcp::'],
      });
      checks.push({
        id: 'rust-test-integration-gate',
        argv: ['rust:test', '--test', 'integration_tests', 'concurrency_gate'],
      });
    } else {
      checks.push({ id: 'rust-test-lib', argv: ['rust:test', '--lib'] });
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
        argv: [
          'exec',
          'python3',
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
  /** @type {{ base: string | null, dryRun: boolean, files: string[] | null }} */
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
 * @param {string} base
 * @returns {string[]}
 */
export function listChangedFiles(base) {
  const result = spawnSync(
    'git',
    ['diff', '--name-only', `${base}...HEAD`],
    {
      cwd: ROOT,
      encoding: 'utf8',
      shell: false,
    },
  );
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
 * Resolve default base: origin/<current upstream base> via loop_base when possible,
 * else origin/HEAD's symbolic ref, else origin/dev/0.9.x.
 */
export function defaultBase() {
  const show = spawnSync(
    'python3',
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

function printHelp() {
  console.log(`Usage: pnpm worker:preflight [-- --base <ref>] [--dry-run] [--files <paths...>]

Runs local checks matched to git changes vs <base>...HEAD.
Rust checks use pnpm rust:* only (never raw cargo).
`);
}

/**
 * @param {string[]} argv
 * @param {{ listFiles?: (base: string) => string[], runCheck?: (argv: string[]) => number }} [deps]
 */
export function main(argv = process.argv.slice(2), deps = {}) {
  const args = parseArgs(argv);
  if (args.help) {
    printHelp();
    return 0;
  }

  const base = args.base || defaultBase();
  const files =
    args.files ??
    (deps.listFiles ? deps.listFiles(base) : listChangedFiles(base));

  if (!files.length) {
    console.log(`worker-preflight: no changes vs ${base}; nothing to run.`);
    return 0;
  }

  const classes = classifyFiles(files);
  const checks = planChecks(classes);

  console.log(`worker-preflight: base=${base} files=${files.length}`);
  for (const file of files) console.log(`  - ${file}`);

  if (!checks.length) {
    console.log('worker-preflight: no matching checks for this diff.');
    return 0;
  }

  for (const check of checks) {
    const display = ['pnpm', ...check.argv].join(' ');
    if (args.dryRun) {
      console.log(`[dry-run] ${check.id}: ${display}`);
      continue;
    }
    console.log(`\n==> ${check.id}: ${display}`);
    const status = deps.runCheck
      ? deps.runCheck(check.argv)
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
    console.error(`worker-preflight: ${error instanceof Error ? error.message : error}`);
    process.exitCode = 1;
  }
}
