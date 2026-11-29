# Nested dev instance

Use this to start a second LibrAgent from your worktree, drive it, and stop it. The running LibrAgent and its data stay untouched.

## Before you start

- Run from your own worktree (`$WT`), after `pnpm install --frozen-lockfile`.
- Check free disk with `df -h $WT`. The first debug build fills `src-tauri/target/` with tens of GB.
- Pick free ports. Vite uses a fixed port with `strictPort` (1420 by default). A running dev instance already holds 1420.
- Make an isolated data dir: `export D=$(mktemp -d)`. Never use the user's data dir.

## Start

```bash
VP=1421   # a free port, check with: ss -ltn | grep :$VP
LIBRAGENT_E2E_CONTROL=1 LIBRAGENT_DATA_DIR=$D setsid \
  pnpm tauri dev --config "{\"build\":{\"devUrl\":\"http://localhost:$VP\",\"beforeDevCommand\":\"pnpm dev --port $VP\"}}" \
  > $D/dev.log 2>&1 &
echo $! > $D/launcher.pid
```

- The Session API asks for port 3030 and takes the next free port (up to 3039) when it is in use.
- Read the bound port from `$D/libragent_v2.dev.db.backend.<pid>.json`. `<pid>` is the app process. Never assume 3030.
- On a machine without a desktop session, run it under `xvfb-run -a`.

## Ready

1. `curl -s http://127.0.0.1:$PORT/api/health` returns `"status":"ok"` and `"ready":true`.
2. `CAP=$(cat $D/e2e_control.cap)`, then `curl -s -H "X-LibrAgent-E2E-Control: $CAP" http://127.0.0.1:$PORT/api/e2e-control/status` returns 200.
3. The UI is rendered when `POST /api/e2e-control/ui/elements` (same header, body `{}`) returns `count` > 0. Connection refused or `count` 0 means it is not ready yet. Wait and try again.

## Drive

- Session API and e2e-control calls are in [../SKILL.md](../SKILL.md). Use `smoke_matrix.cjs --data-dir $D --base-url http://127.0.0.1:$PORT`.
- UI: `ui/navigate`, `ui/elements`, `ui/input`, `ui/wait`. Screenshots: see #3124.

## Stop

- `setsid` puts the launcher in its own process group. Stop that group only: `kill -TERM -- -$(cat $D/launcher.pid)`.
- Check that the app PID and the Vite port are gone (`ss -ltnp | grep :$VP`). If one is still there, kill that PID.
- Never use `pkill` or `killall`, and never kill by image name.
- Then `rm -rf $D`.
