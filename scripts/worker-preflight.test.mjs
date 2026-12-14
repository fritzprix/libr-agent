import assert from 'node:assert/strict';
import { describe, it } from 'node:test';
import {
  classifyFiles,
  isSharedRustPath,
  main,
  parseArgs,
  planChecks,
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
  it('plans TS checks for frontend-only diffs', () => {
    const ids = planChecks(classifyFiles(['src/features/Foo.tsx'])).map(
      (c) => c.id,
    );
    assert.deepEqual(ids, ['lint', 'tsc', 'prettier-ts']);
  });

  it('plans rust:fmt:check and never raw cargo for rust diffs', () => {
    const checks = planChecks(classifyFiles(['src-tauri/src/utils/paths.rs']));
    assert.ok(checks.some((c) => c.id === 'rust-fmt'));
    assert.ok(checks.every((c) => !c.argv.includes('cargo')));
    assert.ok(checks.some((c) => c.argv[0] === 'rust:fmt:check'));
  });

  it('adds broader rust tests for shared runtime paths', () => {
    const ids = planChecks(
      classifyFiles(['src-tauri/src/agent/concurrency.rs']),
    ).map((c) => c.id);
    assert.ok(ids.includes('rust-fmt'));
    assert.ok(ids.includes('rust-test-shared'));
    assert.ok(ids.includes('rust-test-integration-gate'));
  });

  it('plans all four loop suites for loop-skill diffs', () => {
    const ids = planChecks(
      classifyFiles(['.agents/skills/gatekeeper-loop/SKILL.md']),
    ).map((c) => c.id);
    assert.ok(ids.includes('prettier-docs'));
    assert.deepEqual(
      ids.filter((id) => id.startsWith('loop-')),
      [
        'loop-loop-shared',
        'loop-worker-loop',
        'loop-gatekeeper-loop',
        'loop-producer-loop',
      ],
    );
  });

  it('plans i18n and skills audits when those trees change', () => {
    const ids = planChecks(
      classifyFiles([
        'src/locales/en/common.json',
        'src-tauri/bundled_skills/x/SKILL.md',
      ]),
    ).map((c) => c.id);
    assert.ok(!ids.some((id) => id.startsWith('rust-')));
    assert.deepEqual(ids, [
      'prettier-docs',
      'i18n-audit',
      'skills-audit',
      'skills-mirror',
    ]);
  });
});

describe('main dry-run', () => {
  it('exits 0 and does not invoke runCheck when --dry-run', () => {
    let called = false;
    const code = main(
      ['--dry-run', '--base', 'origin/dev/0.9.x', '--files', 'src/a.ts'],
      {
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
      runCheck: (argv) => (argv[0] === 'lint' ? 7 : 0),
    });
    assert.equal(code, 7);
  });
});
