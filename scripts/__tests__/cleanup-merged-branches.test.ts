import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

const require = createRequire(import.meta.url);
const { listLocalBranches } = require('../cleanup-merged-branches.cjs') as {
  listLocalBranches: (opts?: { mergedInto?: string; cwd?: string }) => string[];
};

const gitEnv: NodeJS.ProcessEnv = {
  ...process.env,
  GIT_CONFIG_NOSYSTEM: '1',
  GIT_TERMINAL_PROMPT: '0',
  GIT_OPTIONAL_LOCKS: '0',
  GIT_PAGER: '',
  HUSKY: '0',
  GIT_AUTHOR_NAME: 'Test',
  GIT_AUTHOR_EMAIL: 'test@example.invalid',
  GIT_COMMITTER_NAME: 'Test',
  GIT_COMMITTER_EMAIL: 'test@example.invalid',
};

describe('cleanup-merged-branches listLocalBranches', () => {
  let repo: string;

  const git = (...args: string[]) =>
    execFileSync('git', args, {
      cwd: repo,
      encoding: 'utf8',
      env: gitEnv,
      timeout: 15000,
      windowsHide: true,
    }).trim();

  // #3606: under Windows Defender / parallel load a git spawn can exceed the
  // exec timeout even though the child completed (or finishes after the kill).
  // Setup retries are idempotency-aware: commands safe to repeat (init, config,
  // add) are retried once on spawn timeout; non-idempotent ones (branch create,
  // commit) tolerate an already-completed first attempt instead of failing.
  const spawnTimedOut = (err: unknown) => {
    const e = err as { code?: string; status?: number | null };
    return e?.code === 'ETIMEDOUT' && e?.status == null;
  };

  const retrySpawnTimeout = (fn: () => string, done?: RegExp) => {
    const attempt = () => {
      try {
        return fn();
      } catch (err) {
        if (done && err instanceof Error && done.test(err.message)) return '';
        throw err;
      }
    };
    try {
      return attempt();
    } catch (err) {
      if (!spawnTimedOut(err)) throw err;
      return attempt();
    }
  };

  const commitFile = (file: string) => {
    writeFileSync(join(repo, file), file);
    retrySpawnTimeout(() => git('add', '--', file));
    // A timed-out attempt may already have committed: skip when the file is
    // clean instead of failing with an empty-commit error (#3606).
    if (git('status', '--porcelain', '--', file).trim() !== '') {
      retrySpawnTimeout(
        () => git('commit', '-q', '--no-gpg-sign', '-m', file),
        /nothing to commit/i,
      );
    }
  };

  const createBranch = (name: string, { checkout = false } = {}) => {
    // Branch create is not idempotent: a timed-out first attempt may have
    // created the ref, so tolerate the already-exists outcome and re-switch
    // when the branch still has to be checked out (#3606).
    retrySpawnTimeout(
      () => (checkout ? git('switch', '-q', '-c', name) : git('branch', name)),
      /already exists/i,
    );
    if (checkout) git('switch', '-q', name);
  };

  // Windows git init/commit is slow under Defender; pay setup once and give
  // the hook more than the 10s default. Two tests used to each rebuild the repo.
  beforeAll(() => {
    repo = mkdtempSync(join(tmpdir(), 'cleanup-merged-branches-'));
    retrySpawnTimeout(() => git('init', '-q', '-b', 'main'));
    const hooksDir = join(repo, '.git', 'hooks-disabled');
    mkdirSync(hooksDir);
    retrySpawnTimeout(() => git('config', 'core.hooksPath', hooksDir));
    retrySpawnTimeout(() => git('config', 'core.fsmonitor', 'false'));
    commitFile('base.txt');
    createBranch('dev/0.9.x');
    // Merged: its tip is the base tip.
    createBranch('feat/merged');
    // Not merged: one commit ahead of main.
    createBranch('feat/unmerged', { checkout: true });
    commitFile('extra.txt');
  }, 60000);

  afterAll(() => {
    // A killed git process can still hold the temp dir for a moment; let the
    // removal retry the handle instead of failing the suite with EBUSY (#3606).
    rmSync(repo, {
      recursive: true,
      force: true,
      maxRetries: 5,
      retryDelay: 500,
    });
  });

  it('lists real branches only when HEAD is detached (#2707)', () => {
    git('switch', '-q', '--detach', 'main');
    // The line that used to reach `git merge-base` and crash the script.
    // Git prints it in the user's language, so match its shape, not its text.
    expect(git('branch', '--format=%(refname:short)')).toMatch(/^\(.+\)$/m);

    const branches = listLocalBranches({ cwd: repo });

    expect(branches.sort()).toEqual(['feat/merged', 'feat/unmerged']);
    for (const branch of branches) {
      // Every name must be a ref that `git merge-base` accepts.
      expect(() => git('rev-parse', '--verify', branch)).not.toThrow();
    }
  });

  it('leaves out main and dev/* and filters by --merged', () => {
    git('switch', '-q', 'main');

    expect(listLocalBranches({ cwd: repo }).sort()).toEqual([
      'feat/merged',
      'feat/unmerged',
    ]);
    expect(listLocalBranches({ mergedInto: 'main', cwd: repo })).toEqual([
      'feat/merged',
    ]);
  });
});
