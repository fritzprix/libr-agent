#!/usr/bin/env bash
# Runs the two liblet acceptance cases inside the container (#3349):
#   1. success — the mock endpoint answers, liblet exits 0 and prints the reply;
#   2. failure — the base URL points at a closed port, liblet exits 1.
# liblet stderr is tee'd to $OUT_DIR/liblet-stderr.log so CI can upload it
# when the job fails. The container runs with --network none, so the mock on
# 127.0.0.1 is the only reachable endpoint.
set -u

PORT="${MOCK_PORT:-8765}"
OUT_DIR="${OUT_DIR:-/out}"

if mkdir -p "$OUT_DIR" 2>/dev/null && [ -d "$OUT_DIR" ]; then
  LOG="$OUT_DIR/liblet-stderr.log"
else
  LOG=/dev/null
fi

python3 /opt/liblet-container/mock_openai.py "$PORT" &
mock_pid=$!

# Wait for the mock to accept connections. bash /dev/tcp, no curl in image.
for _ in $(seq 1 50); do
  if (exec 3<>"/dev/tcp/127.0.0.1/$PORT") 2>/dev/null; then
    exec 3>&-
    break
  fi
  sleep 0.2
done

export LIBRAGENT_LLM_PROVIDER=openai
export LIBRAGENT_LLM_MODEL=mock-model
export LIBRAGENT_LLM_API_KEY=mock-key
export LIBRAGENT_LLM_BASE_URL="http://127.0.0.1:$PORT/v1"

rc=0

# Case 1: success. Exit 0 and the mock reply on stdout.
out="$(liblet -p 'Say hello' --execution-mode yolo --timeout 60 --output-format json 2>>"$LOG")"
case_rc=$?
echo "$out"
if [ "$case_rc" -ne 0 ]; then
  echo "FAIL success case: exit $case_rc, expected 0" >&2
  rc=1
elif ! printf '%s' "$out" | grep -q 'Hello from the liblet container mock endpoint.'; then
  echo "FAIL success case: mock reply missing from output" >&2
  rc=1
else
  echo "PASS success case: exit 0 with the mock reply"
fi

# Case 2: failure. Closed port, provider unreachable, exit 1.
LIBRAGENT_LLM_BASE_URL="http://127.0.0.1:9/v1" \
  liblet -p 'Say hello' --execution-mode yolo --timeout 60 --output-format json \
  >>"$LOG" 2>&1
case2_rc=$?
if [ "$case2_rc" -ne 1 ]; then
  echo "FAIL error case: exit $case2_rc, expected 1" >&2
  rc=1
else
  echo "PASS error case: exit 1 on the closed port"
fi

kill "$mock_pid" 2>/dev/null || true
wait "$mock_pid" 2>/dev/null || true

if [ "$rc" -eq 0 ]; then
  echo "liblet container job: both cases passed"
else
  echo "liblet container job: cases failed" >&2
fi
exit "$rc"