import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  classifyFiles,
  filterExisting,
  formatCheckCommand,
  isSharedRustPath,
  main,
  parseArgs,
  planChecks,
  resolvePython,
} from './worker-preflight.mjs';

describe('parseArgs', () => {
  it('parses --base, --dry-run, and --files', () => {
    assert.deepEqual(
      parseArgs([
        '--base',
        'origin/dev/0.9.x',
        '--dry-run',
        '--files',
        'src/a.ts',
        'src-tauri/src/lib.rs',
      ]),
      {
        base: 'origin/dev/0.9.x',
        dryRun: true,
        files: ['src/a.ts', 'src-tauri/src/lib.rs'],
      },
    );
  });
});

describe('resolvePython', () => {
  it('uses python on win32 and python3 on POSIX', () => {
    assert.equal(resolvePython('win32'), 'python');
    assert.equal(resolvePython('linux'), 'python3');
    assert.equal(resolvePython('darwin'), 'python3');
  });
});

describe('filterExisting', () => {
  it('drops deleted paths while keeping present ones', () => {
    const exists = (rel) => rel === 'src/alive.ts';
    assert.deepEqual(filterExisting(['src/alive.ts', 'src/gone.ts'], exists), [
      'src/alive.ts',
    ]);
  });
});

describe('classifyFiles / isSharedRustPath', () => {
  it('flags frontend, locales, docs, bundled skills, rust, and loop skills', () => {
    const c = classifyFiles([
      'src/features/Foo.tsx',
      'src/locales/en/common.json',
      'docs/user/index.md',
      'src-tauri/bundled_skills/x/SKILL.md',
      'src-tauri/src/lib.rs',
      '.agents/skills/worker-loop/SKILL.md',
    ]);
    assert.equal(c.frontend, true);
    assert.equal(c.locales, true);
    assert.equal(c.docsOrConfig, true);
    assert.equal(c.bundledSkills, true);
    assert.equal(c.rust, true);
    assert.equal(c.loopSkills, true);
    assert.ok(c.tsPrettierFiles.includes('src/features/Foo.tsx'));
  });

  it('marks shared rust paths for agent/mcp/executor/compaction', () => {
    assert.equal(isSharedRustPath('src-tauri/src/agent/concurrency.rs'), true);
    assert.equal(isSharedRustPath('src-tauri/src/mcp/builtin/mod.rs'), true);
    assert.equal(
      isSharedRustPath('src-tauri/src/session_manager/compact/mod.rs'),
      true,
    );
    assert.equal(isSharedRustPath('src-tauri/src/utils/paths.rs'), false);
  });
});

describe('planChecks', () => {
  const allExist = () => true;

  it('plans TS checks for frontend-only diffs', () => {
    const ids = planChecks(classifyFiles(['src/features/Foo.tsx']), {
      exists: allExist,
    }).map((c) => c.id);
    assert.deepEqual(ids, ['lint', 'tsc', 'prettier-ts']);
  });

  it('plans rust:fmt:check and never raw cargo for rust diffs', () => {
    const checks = planChecks(classifyFiles(['src-tauri/src/utils/paths.rs']), {
      exists: allExist,
    });
    assert.ok(checks.some((c) => c.id === 'rust-fmt'));
    assert.ok(checks.every((c) => !c.argv.includes('cargo')));
    assert.ok(checks.some((c) => c.argv[0] === 'rust:fmt:check'));
  });

  it('runs one lib filter per shared-rust check (valid cargo TESTNAME)', () => {
    const checks = planChecks(
      classifyFiles(['src-tauri/src/agent/concurrency.rs']),
      { platform: 'linux', exists: allExist },
    );
    const libChecks = checks.filter((c) => c.id.startsWith('rust-test-lib-'));
    assert.deepEqual(
      libChecks.map((c) => c.argv),
      [
        ['rust:test', '--lib', 'agent::'],
        ['rust:test', '--lib', 'session_manager::'],
        ['rust:test', '--lib', 'mcp::'],
      ],
    );
    assert.ok(checks.some((c) => c.id === 'rust-test-integration-gate'));
  });

  it('skips integration_tests on win32', () => {
    const checks = planChecks(
      classifyFiles(['src-tauri/src/agent/concurrency.rs']),
      { platform: 'win32', exists: allExist },
    );
    assert.ok(!checks.some((c) => c.id === 'rust-test-integration-gate'));
    assert.ok(checks.some((c) => c.id === 'rust-test-lib-agent'));
  });

  it('excludes deleted files from prettier argv but still plans lint/tsc', () => {
    const exists = (rel) => rel !== 'src/deleted.tsx';
    const checks = planChecks(
      classifyFiles(['src/alive.tsx', 'src/deleted.tsx']),
      { exists },
    );
    const prettier = checks.find((c) => c.id === 'prettier-ts');
    assert.ok(prettier);
    assert.deepEqual(prettier.argv.slice(3), ['src/alive.tsx']);
    assert.ok(checks.some((c) => c.id === 'lint'));
  });

  it('plans python runner (not pnpm exec python3) for loop suites', () => {
    const checks = planChecks(
      classifyFiles(['.agents/skills/gatekeeper-loop/SKILL.md']),
      { platform: 'win32', exists: allExist },
    );
    const loop = checks.filter((c) => c.id.startsWith('loop-'));
    assert.equal(loop.length, 4);
    assert.ok(loop.every((c) => c.runner === 'python'));
    assert.ok(loop.every((c) => !c.argv.includes('python3')));
    assert.equal(formatCheckCommand(loop[0], 'win32').split(' ')[0], 'python');
    assert.equal(formatCheckCommand(loop[0], 'linux').split(' ')[0], 'python3');
  });

  it('plans i18n and skills audits when those trees change', () => {
    const ids = planChecks(
      classifyFiles([
        'src/locales/en/common.json',
        'src-tauri/bundled_skills/x/SKILL.md',
      ]),
      { exists: allExist },
    ).map((c) => c.id);
    assert.ok(!ids.some((id) => id.startsWith('rust-')));
    assert.deepEqual(ids, [
      'prettier-docs',
      'i18n-audit',
      'skills-audit',
      'skills-mirror',
    ]);
  });

  it('plans docs-flanking for docs/user markdown diffs', () => {
    const checks = planChecks(
      classifyFiles([
        'docs/user/guides/recipes.md',
        'docs/user/en/index.md',
        'src/features/Foo.tsx',
      ]),
      { exists: allExist },
    );
    const flanking = checks.find((c) => c.id === 'docs-flanking');
    assert.ok(flanking);
    assert.deepEqual(flanking.argv.slice(3), [
      'docs/user/guides/recipes.md',
      'docs/user/en/index.md',
    ]);
  });
});

describe('main dry-run', () => {
  it('exits 0 and does not invoke runCheck when --dry-run', () => {
    let called = false;
    const code = main(
      ['--dry-run', '--base', 'origin/dev/0.9.x', '--files', 'src/a.ts'],
      {
        exists: () => true,
        runCheck: () => {
          called = true;
          return 0;
        },
      },
    );
    assert.equal(code, 0);
    assert.equal(called, false);
  });

  it('returns the failing check exit code', () => {
    const code = main(['--base', 'origin/x', '--files', 'src/a.ts'], {
      exists: () => true,
      runCheck: (check) => (check.id === 'lint' ? 7 : 0),
    });
    assert.equal(code, 7);
  });

  it('fails fast with exit 1 when merge commits exist vs base', () => {
    let called = false;
    const code = main(['--base', 'origin/dev/0.9.x'], {
      listMergeCommits: () => ['deadbeef1234'],
      listDirtyTrackedFiles: () => [],
      listFiles: () => ['src/a.ts'],
      exists: () => true,
      runCheck: () => {
        called = true;
        return 0;
      },
    });
    assert.equal(code, 1);
    assert.equal(called, false);
  });

  it('continues with a warning when dirty tracked files exist and no merge commits', () => {
    const ran = [];
    const code = main(['--base', 'origin/dev/0.9.x'], {
      listMergeCommits: () => [],
      listDirtyTrackedFiles: () => ['M src/a.ts'],
      listFiles: () => ['src/a.ts'],
      exists: () => true,
      runCheck: (check) => {
        ran.push(check.id);
        return 0;
      },
    });
    assert.equal(code, 0);
    assert.ok(ran.includes('lint'));
  });
});
