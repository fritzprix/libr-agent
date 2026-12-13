#!/usr/bin/env python3
"""Minimal OpenAI-compatible endpoint for the libragent-cli container job (#3349).

Serves one fixed reply for POST /v1/chat/completions, both non-stream and
stream (SSE). Binds to 127.0.0.1 only: the container runs with
`docker run --network none`, so loopback is the only interface that
exists. Standard library only — the image installs python3-minimal.
"""

import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

REPLY = "Hello from the libragent-cli container mock endpoint."
MODEL = "mock-model"


class _Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        # Keep the CI log to the case results.
        pass

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            self.send_error(404, "unknown path")
            return
        length = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(length) or b"{}")
        if body.get("stream"):
            self._send_stream()
        else:
            self._send_json()

    def _completion(self):
        return {
            "id": "chatcmpl-mock",
            "object": "chat.completion",
            "model": MODEL,
            "choices": [
                {
                    "index": 0,
                    "message": {"role": "assistant", "content": REPLY},
                    "finish_reason": "stop",
                }
            ],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
        }

    def _send_json(self):
        payload = json.dumps(self._completion()).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def _send_stream(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        chunk = {
            "id": "chatcmpl-mock",
            "object": "chat.completion.chunk",
            "model": MODEL,
            "choices": [
                {
                    "index": 0,
                    "delta": {"role": "assistant", "content": REPLY},
                    "finish_reason": None,
                }
            ],
        }
        self.wfile.write(b"data: " + json.dumps(chunk).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8765
    server = ThreadingHTTPServer(("127.0.0.1", port), _Handler)
    server.serve_forever()


if __name__ == "__main__":
    main()