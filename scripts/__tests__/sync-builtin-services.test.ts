import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { describe, expect, it } from 'vitest';

const SCRIPT = path.join(process.cwd(), 'scripts/sync-builtin-services.cjs');
const RUST_REL = 'src-tauri/src/mcp/builtin/service_id.rs';
const TS_REL = 'src/lib/generated/builtin-services.ts';

/**
 * Rust source with the shapes issue #3663 is about: a cfg-gated `desktop`
 * arm (the attribute string used to leak into the alias list) and a
 * multi-pattern arm.
 */
const FIXTURE_RUST = `pub enum BuiltinServiceId {
    Planning,
    History,
    #[cfg(feature = "gui")]
    Desktop,
}

impl BuiltinServiceId {
    pub fn from_alias(alias: &str) -> Option<Self> {
        match alias.trim().to_lowercase().as_str() {
            "planning" => Some(Self::Planning),
            "history" | "dataset" => Some(Self::History),
            #[cfg(feature = "gui")]
            "desktop" => Some(Self::Desktop),
            _ => None,
        }
    }
}

pub const BUILTIN_SERVICE_REGISTRY: &[BuiltinServiceEntry] = &[
    BuiltinServiceEntry {
        variant: BuiltinServiceId::Planning,
        canonical: "planning",
        optional: true,
    },
    BuiltinServiceEntry {
        variant: BuiltinServiceId::History,
        canonical: "history",
        optional: true,
    },
    #[cfg(feature = "gui")]
    BuiltinServiceEntry {
        variant: BuiltinServiceId::Desktop,
        canonical: "desktop",
        optional: true,
    },
];
`;

/** Registry present, but the from_alias match block was refactored away. */
const FIXTURE_RUST_WITHOUT_MATCH = `pub const BUILTIN_SERVICE_REGISTRY: &[BuiltinServiceEntry] = &[
    BuiltinServiceEntry {
        variant: BuiltinServiceId::Planning,
        canonical: "planning",
        optional: false,
    },
];
`;

/** Mirror the repo layout under a temp dir and copy the production script in. */
function makeFixtureTree(rustSource: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'builtin-services-'));
  fs.mkdirSync(path.join(dir, 'scripts'), { recursive: true });
  fs.mkdirSync(path.join(dir, path.dirname(RUST_REL)), { recursive: true });
  fs.mkdirSync(path.join(dir, path.dirname(TS_REL)), { recursive: true });
  fs.copyFileSync(SCRIPT, path.join(dir, 'scripts/sync-builtin-services.cjs'));
  fs.writeFileSync(path.join(dir, RUST_REL), rustSource);
  return dir;
}

function runScript(dir: string, args: string[] = []) {
  return spawnSync(
    process.execPath,
    [path.join(dir, 'scripts/sync-builtin-services.cjs'), ...args],
    { cwd: dir, encoding: 'utf8' },
  );
}

function aliasList(ts: string): string[] {
  const block = ts.match(
    /ALL_BUILTIN_SERVICE_ALIASES = \[([\s\S]*?)\] as const;/,
  );
  expect(block).not.toBeNull();
  return [...block![1].matchAll(/'([^']+)'/g)].map((m) => m[1]);
}

describe('sync-builtin-services', () => {
  it('takes aliases only from match arm patterns, never from #[cfg(...)] attributes', () => {
    const dir = makeFixtureTree(FIXTURE_RUST);
    const run = runScript(dir);
    expect(run.status).toBe(0);

    const aliases = aliasList(fs.readFileSync(path.join(dir, TS_REL), 'utf8'));
    expect(aliases).toContain('planning');
    expect(aliases).toContain('history');
    expect(aliases).toContain('dataset'); // multi-pattern arm
    expect(aliases).toContain('desktop'); // cfg-gated arm stays listed
    expect(aliases).not.toContain('gui'); // attribute string must not leak
  });

  it('--check passes on a fresh file and does not write', () => {
    const dir = makeFixtureTree(FIXTURE_RUST);
    runScript(dir);
    const tsPath = path.join(dir, TS_REL);
    const before = fs.readFileSync(tsPath, 'utf8');

    const check = runScript(dir, ['--check']);
    expect(check.status).toBe(0);
    expect(check.stdout).toContain('up to date');
    expect(fs.readFileSync(tsPath, 'utf8')).toBe(before);
  });

  it('--check fails on drift, names the fix command, and does not write', () => {
    const dir = makeFixtureTree(FIXTURE_RUST);
    runScript(dir);
    const tsPath = path.join(dir, TS_REL);
    const drifted = fs
      .readFileSync(tsPath, 'utf8')
      .replace("  'dataset',\n", '');
    fs.writeFileSync(tsPath, drifted);

    const check = runScript(dir, ['--check']);
    expect(check.status).toBe(1);
    expect(check.stderr).toContain('pnpm sync-builtin-services');
    expect(fs.readFileSync(tsPath, 'utf8')).toBe(drifted);
  });

  it('fails loudly when the from_alias match block is missing', () => {
    const dir = makeFixtureTree(FIXTURE_RUST_WITHOUT_MATCH);
    const run = runScript(dir);
    expect(run.status).toBe(1);
    expect(run.stderr).toContain('from_alias');
    expect(fs.existsSync(path.join(dir, TS_REL))).toBe(false);
  });

  it('the committed generated file matches the generator output', () => {
    const check = spawnSync(process.execPath, [SCRIPT, '--check'], {
      cwd: process.cwd(),
      encoding: 'utf8',
    });
    expect(check.status).toBe(0);
  });
});
