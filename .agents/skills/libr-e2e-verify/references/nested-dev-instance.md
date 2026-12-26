# Nested dev instance

Use this to start a second LibrAgent from your worktree, drive it, and stop it. The running LibrAgent and its data stay untouched.

## Before you start

- Run from your own worktree (`$WT`), after `pnpm install --frozen-lockfile`.
- Check free disk with `df -h $WT`. The first debug build puts more than 10 GB in `src-tauri/target/` and takes about 7 minutes.
- Pick a free Vite port. Vite uses `strictPort` on 1420, and a running dev instance already holds 1420. Do not use 1421 when `TAURI_DEV_HOST` is set, because Vite then uses 1421 for HMR.
- Make an isolated data dir: `export D=$(mktemp -d)`. Never use the user's data dir.

## Start

```bash
VP=1430   # a free port, check with: ss -ltn | grep :$VP
LIBRAGENT_E2E_CONTROL=1 LIBRAGENT_DATA_DIR=$D setsid xvfb-run -a -f $D/Xauthority \
  pnpm tauri dev --config "{\"build\":{\"devUrl\":\"http://localhost:$VP\",\"beforeDevCommand\":\"pnpm dev --port $VP\"}}" \
  > $D/dev.log 2>&1 &
echo $! > $D/launcher.pid
```

`xvfb-run` runs the window on a virtual display and keeps its auth file in `$D`. Remove `xvfb-run -a -f $D/Xauthority` only when you must see the window.

The Session API asks for port 3030 and takes the next free port (up to 3039). Never assume 3030. Wait for the port file and read it:

```bash
until ls $D/libragent_v2.dev.db.backend.*.json >/dev/null 2>&1; do sleep 10; done
PORT=$(python3 -c "import glob,json; print(json.load(open(glob.glob('$D/libragent_v2.dev.db.backend.*.json')[0]))['port'])")
```

## Ready

1. `KEY=$(cat $D/session_api_key)`, then `curl -s -H "Authorization: Bearer $KEY" http://127.0.0.1:$PORT/api/health` returns `"status":"ok"` and `"ready":true`. A `401` means the key file is missing or wrong.
2. `CAP=$(cat $D/e2e_control.cap)`, then `curl -s -H "X-LibrAgent-E2E-Control: $CAP" http://127.0.0.1:$PORT/api/e2e-control/status` returns 200.
3. The UI is rendered when `POST /api/e2e-control/ui/elements` (same header, body `{}`) returns `count` > 0. Connection refused or `count` 0 means it is not ready yet. Wait and try again.

## Drive

- Session API and e2e-control calls are in [../SKILL.md](../SKILL.md).
- Smoke matrix:

  ```bash
  mkdir -p $D/ws
  curl -s -H "Authorization: Bearer $KEY" http://127.0.0.1:$PORT/api/assistants   # pick an assistant id
  node .agents/skills/libr-e2e-verify/scripts/smoke_matrix.cjs \
    --assistant <id> --data-dir $D --base-url http://127.0.0.1:$PORT --workspace $D/ws \
    --api-token "$KEY"
  ```

  A new data dir has no LLM provider key; without one, `poll` and `transcript` also
  fail. `--api-token` carries the Session API Bearer key (#3786) — every matrix call
  gets HTTP 401 without it.

- UI: `ui/navigate`, `ui/elements`, `ui/input`, `ui/wait`. Screenshots: see #3124.

## Stop

```bash
L=$(cat $D/launcher.pid)
kill -TERM -- -$L
ps -eo pid,sid,cmd | awk -v s=$L '$2==s'   # must print nothing
ss -ltnp | grep -E ":$VP|:$PORT"           # must print nothing
rm -rf $D
```

- `setsid` makes the launcher a session leader. pnpm starts the app and Vite in new process groups, but they stay in that session. The kill stops them through pnpm.
- When `ps` still prints a process, kill that PID.
- Never use `pkill` or `killall`, and never kill by image name.
