# Release Freeze Gate

The automated approval process for cutting a release. Run it on the commit you intend to
freeze, before you tag.

## Why this exists

Every green E2E run in this repository verifies a **debug build**, not the artifact we ship.
The E2E control plane is compiled out of release binaries:

- `src-tauri/src/server/routes.rs` gates the control-plane routes behind
  `#[cfg(all(debug_assertions, feature = "gui"))]`.
- Release builds therefore return `404` on `/api/e2e-control/*`.
- `libr-e2e-verify`'s own precondition states "E2E runs against a debug build of a known
  commit".

That gap has already produced two release-only breakages in the `v0.9.37` window:

- **#3653** — `E0433: cannot find e2e_control in server` when building release binaries, from
  a `#[tauri::command]` registered unconditionally in `tauri::generate_handler![]` while
  `server::e2e_control` is debug-gated.
- **#3664** — gate e2e helpers to match the `e2e_control` cfg.

Two further holes the audit found:

- `ci.yml` never compiles the GUI app in the **release** profile. The only `--release` GUI
  build is `release.yml`'s `tauri-action`, which runs *after* the tag is pushed. An
  E0433-class bug reaches the freeze undetected.
- `pnpm i18n:audit` and `pnpm i18n:standards` ran in **no workflow**, despite four i18n PRs
  in that window (#3608 alone added 66 missing keys across 8 locales).

The fix is not a new E2E suite. The Session API is **not** cfg-gated — `src-tauri/src/lib.rs`
declares `pub mod server;` unconditionally and `routes.rs` mounts `/api/sessions` and
`/api/health` without a cfg attribute — so a release build is fully verifiable over HTTP
today, with zero new server code.

## What the gate checks

`scripts/release-freeze-gate.mjs` plus `.github/workflows/release-gate.yml`, in order:

| # | Check | Pass condition | Catches |
| --- | --- | --- | --- |
| 1 | Release-profile compile (GUI) | `pnpm rust:check --release` exits 0 | #3653-class `E0433` |
| 2 | Release-profile compile (headless) | `pnpm rust:check --no-default-features --features workspace-str-replace --release` exits 0 | headless/release feature drift |
| 3 | i18n key parity | `pnpm i18n:audit` — all 8 locales at 100%, zero missing/extra/variable mismatches | #3608-class drift |
| 4 | i18n language standards | `pnpm i18n:standards` exits 0 | jargon and parity regressions |
| 5 | Release binary present | `src-tauri/target/release/libragent` exists | building the wrong profile |
| 6 | Provenance | `GET /api/health` reports `buildSha` matching the frozen SHA and `buildDirty == false` | tagging a dirty or stale tree |
| 7 | **Control plane absent** | `GET /api/e2e-control/status` returns **404** | debug code leaking into a release build (#3653/#3664) |
| 8 | Session lifecycle | `smoke_matrix.cjs` over the Session API: health → create → message → poll → transcript → terminate + delete | runtime regressions in the shipped binary |

Check 7 is the one worth memorising: on a release build a `200` from
`/api/e2e-control/status` is a **failure**, not a pass.

The smoke matrix runs with `--execution-mode yolo` because the control plane is absent. That
is the designed path, not a degradation — `smoke_matrix.cjs` records the control-plane step
as `absent (yolo/unsafe fallback)` rather than a failure.

## Approval process

1. **Freeze the commit.** Decide the SHA. Everything downstream is pinned to it.
2. **Run the gate.** GitHub → *Actions* → *Release Freeze Gate* → *Run workflow*. Leave
   `frozen_sha` empty to gate the selected ref, or paste the SHA to gate a specific commit.
   Set `skip_smoke` only when you need the static checks and assertions without a full
   Session API run.
3. **Read the verdict.** The job summary prints one `PASS`/`FAIL` row per check, and the run
   uploads a `release-freeze-record` artifact containing `release-freeze-record.json` and
   `app.log`. Any `FAIL` row blocks the release.
4. **Record the result.** Attach the artifact to the release tracking issue, or paste the
   verdict table into it. The record must name the frozen SHA — an unattributed pass proves
   nothing.
5. **Tag.** Only after step 4 is recorded, cut the tag. `release.yml` then builds and
   publishes; this gate does not replace it.

A `FAIL` is diagnosed, not rerun-until-green. Fix, re-freeze, re-run.

### Local run

The gate needs a release binary; building it is the caller's job.

```bash
pnpm tauri build --no-bundle
node scripts/release-freeze-gate.mjs \
  --out .libragent/tmp/release-gate \
  --expect-sha "$(git rev-parse HEAD)"
```

It starts its own mock LLM server, so no API key is required, and uses an isolated profile
under `--out` — never the primary profile.

## Scope boundaries

- **No new jobs on `pull_request: [opened, synchronize]`.** `ci.yml` gates PR Test jobs on
  the `gatekeeper:review-clean` label to avoid runner congestion, so this gate is
  dispatch-triggered and runs per freeze, not per push.
- **It does not re-run what `ci.yml` already covers.** Lint, `rust:lock:check`, tool-names,
  `skills:audit`, `skills:mirror:check`, frontend tests, smoke-matrix guard tests, `tsc`,
  bundle budget, Rust integration tests, clippy, fmt, `npm audit`, and `cargo audit` already
  run on every PR. Only the four missing checks live here.
- **It does not bundle or sign.** `--no-bundle` verifies the binary; `release.yml` owns the
  installer.
- **It does not replace `release-head-self-e2e`.** That workflow maps the release→HEAD diff
  onto the 85 Harbor coverage cases and decides *which* scenarios to exercise. This gate
  decides whether the artifact is shippable at all. Run the diff-targeted cases separately
  for a wide freeze.

## Related issues

- **#3697** — the work items behind this gate.