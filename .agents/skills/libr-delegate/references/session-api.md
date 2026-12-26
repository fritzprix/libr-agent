# Session API (curl)

Load when making HTTP calls. Base URL: see SKILL.md (per-pid port files under `~/.libragent/` or `3030`).

Every call needs `Authorization: Bearer $KEY` by default (#3786): an injected
`LIBRAGENT_SESSION_API_KEY` wins, otherwise read the owner's local key file. The
examples below carry the header explicitly.

```bash
KEY="${LIBRAGENT_SESSION_API_KEY:-$(cat "${XDG_DATA_HOME:-$HOME/.local/share}/com.fritzprix.libragent/session_api_key" 2>/dev/null)}"
PORT=""
for f in "$HOME"/.libragent/http_port.*; do
  p=$(cat "$f" 2>/dev/null) || continue
  curl -sf -m 1 -H "Authorization: Bearer ${KEY}" "http://127.0.0.1:$p/api/health" >/dev/null 2>&1 && PORT=$p && break
done
BASE="http://127.0.0.1:${PORT:-3030}"
```

## Health / assistants

```bash
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/health"
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/assistants"
```

Pick an `assistantId` from the assistants list for create.

## Create session

### Preferred: write JSON to a file, then curl

Long `request` bodies and shell escaping break easily with inline `-d`. Prefer
Python (or similar) writing a file, then validate before POST.

```bash
ASSISTANT_ID="…"          # from GET /api/assistants
WORKSPACE="/absolute/path" # optional
PAYLOAD=/tmp/libr-delegate-create.json

# IMPORTANT: <<'PY' does NOT expand shell vars. Pass paths as Python string
# literals (or use unquoted <<PY carefully). Never reference WORKSPACE as a
# bare Python name inside <<'PY' — that yields NameError → empty file → 400.
python3 - <<PY
import json
from pathlib import Path
Path("$PAYLOAD").write_text(json.dumps({
    "assistantId": "$ASSISTANT_ID",
    "name": "cursor-delegate",
    "workspacePath": "$WORKSPACE",
    "executionMode": "yolo",
    "request": """self-contained task here""",
}, ensure_ascii=False))
PY

# Guard: refuse empty / invalid JSON (empty body → HTTP 400
# "Request body deserialize error: EOF while parsing a value")
test -s "$PAYLOAD" || { echo "empty payload: $PAYLOAD"; exit 1; }
python3 -m json.tool "$PAYLOAD" >/dev/null || { echo "invalid JSON: $PAYLOAD"; exit 1; }

curl -sS -X POST "$BASE/api/sessions" \
  -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' \
  -d @"$PAYLOAD"
```

### Inline JSON (short payloads only)

```bash
curl -sS -X POST "$BASE/api/sessions" \
  -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' \
  -d '{
    "assistantId": "'"$ASSISTANT_ID"'",
    "name": "cursor-delegate",
    "request": "'"$TASK"'",
    "workspacePath": "'"$WORKSPACE"'",
    "executionMode": "yolo"
  }'
```

Optional lineage:

```json
"parentSessionId": "<exact parent id>"
```

Optional caps: `maxDepth`, `maxFanout`.

Response includes exact `id` (new sessions: 10 hex). Use that id for all later calls.

Idle create (no LLM until message):

```bash
curl -sS -X POST "$BASE/api/sessions" \
  -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' \
  -d "{\"assistantId\":\"$ASSISTANT_ID\",\"executionMode\":\"yolo\"}"
```

## Send / follow-up message

```bash
curl -sS -X POST "$BASE/api/sessions/$SID/messages" \
  -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' \
  -d '{"content":"…","source":"api"}'
```

`idle` → starts workflow. `busy` → queues.

## Status / messages / children

```bash
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/sessions/$SID"
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/sessions/$SID/messages?limit=50"
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/sessions/$SID/children"
```

**Wire statuses are lowercase** (`SessionStatus` uses
`serde(rename_all = "lowercase")`):

`idle` | `busy` | `paused` | `error` | `queued` | `provisioning`

Do **not** poll with PascalCase (`Idle`/`Busy`) — those strings never appear
in JSON and a case-sensitive `case`/`==` will spin forever after completion.

## Extract transcript (before delete)

Session API has no dedicated trace/export route. Dump message history while
the session still exists (default `limit` is 50):

```bash
OUT=".libragent/work/libr-delegate-${SID}-messages.json"
mkdir -p "$(dirname "$OUT")"
curl -sS -H "Authorization: Bearer $KEY" "$BASE/api/sessions/$SID/messages?limit=500" > "$OUT"
```

Use the latest assistant message as the handoff result; keep `$OUT` when you
need tool/role history after cleanup.

## Resume / terminate / delete

For one-shot delegates, prefer this order: **extract → terminate → delete**.

```bash
curl -sS -H "Authorization: Bearer $KEY" -X POST "$BASE/api/sessions/$SID/resume"
curl -sS -H "Authorization: Bearer $KEY" -X POST "$BASE/api/sessions/$SID/terminate"
curl -sS -H "Authorization: Bearer $KEY" -X DELETE "$BASE/api/sessions/$SID"
```

Delete cascades descendants; response includes `deletedIds`. After DELETE,
`GET …/messages` is gone — do not delete first if you still need the dump.

## Channel inject (optional)

Scoped wake alternative to messages:

```bash
curl -sS -X POST "$BASE/api/sessions/$SID/channel" \
  -H "Authorization: Bearer $KEY" \
  -H 'content-type: application/json' \
  -d '{"serverName":"cursor-delegate","content":"event summary","meta":{}}'
```

Prefer `/messages` for normal task handoffs.

## Polling

Prefer the skill helper (lowercases + backoff + exits on terminal):

```bash
# from repo root
./.agents/skills/libr-delegate/scripts/poll-until-done.sh "$SID" "$BASE"
```

Manual loop (always `.lower()` the status):

```bash
for i in $(seq 1 40); do
  status=$(curl -sS --max-time 10 -H "Authorization: Bearer $KEY" "$BASE/api/sessions/$SID" \
    | python3 -c 'import sys,json; print(json.load(sys.stdin).get("status","").lower())')
  echo "poll=$i status=$status"
  case "$status" in idle|error|paused) break ;; esac
  if [ "$i" -lt 5 ]; then sleep 2
  elif [ "$i" -lt 15 ]; then sleep 4
  else sleep 6
  fi
done
```

Terminal: `idle` | `error` | `paused`. Non-terminal: `busy` | `queued` |
`provisioning`. Respect rate-limit / backoff headers if present. Full schema:
`docs/api/http_api.md`.
