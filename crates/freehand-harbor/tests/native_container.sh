#!/usr/bin/env bash
# Run the real pinned Linux Freehand CLI in a Linux container against a scripted local provider.
#
#   tests/native_container.sh [arm64|x86_64|both]
#
# No model endpoint, credentials, signing or publishing is involved: the provider is a local
# Python HTTP server started inside the container.
set -euo pipefail
crate="$(cd "$(dirname "$0")/.." && pwd)"
repo="$(cd "$crate/../.." && pwd)"
requested="${1:-both}"
image="${FREEHAND_NATIVE_IMAGE:-python:3.13-slim-trixie}"

if ! command -v docker >/dev/null 2>&1 || ! docker info >/dev/null 2>&1; then
    echo "BLOCKED: docker is unavailable; cannot execute the Linux CLI container case" >&2
    exit 77
fi

"$crate/scripts/stager.sh" --check --out "$crate/python/freehand_harbor_assets" >/dev/null

run_one() {
    local arch="$1" platform="$2" binary
    binary="$crate/python/freehand_harbor_assets/bin/freehand-linux-$arch"
    [ -x "$binary" ] || { echo "missing staged $arch artifact: $binary" >&2; exit 1; }
    local work
    work="$(mktemp -d)"
    mkdir -p "$work/session"
    printf 'You are an offline fixture harness.\n' > "$work/session/prompt.md"
    printf '<environment>\ncwd: /app (the task container; you are fixture)\n</environment>\n\nContainer smoke task.\n' \
        > "$work/session/task.md"
    cat > "$work/session/config.json" <<'JSON'
{
  "model": "gpt-6-astra",
  "api_base": "http://127.0.0.1:18080/v1",
  "provider": "openai-responses",
  "api_key_env": "FREEHAND_FIXTURE_KEY",
  "auth": "api_key",
  "stream": false,
  "prompt_cache_key": false,
  "reasoning_effort": "high",
  "pricing_per_token": {"input": 1e-5, "cached_input": 1e-6, "output": 5e-5},
  "max_turns": 1,
  "workdir": "/tmp",
  "status_line": false
}
JSON
    cat > "$work/provider.py" <<'PY'
import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer

session = sys.argv[1]


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("content-length", "0"))
        body = self.rfile.read(length)
        with open(f"{session}/request.json", "wb") as stream:
            stream.write(body)
        with open(f"{session}/request_headers.json", "w", encoding="utf-8") as stream:
            json.dump({"authorization": self.headers.get("authorization")}, stream)
        response = json.dumps({
            "id": "resp_container",
            "status": "completed",
            "output": [{
                "type": "message",
                "id": "msg_container",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "container complete"}],
            }],
            "usage": {"input_tokens": 10, "output_tokens": 5},
        }).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)

    def log_message(self, *_args):
        pass


server = HTTPServer(("127.0.0.1", 18080), Handler)
with open(f"{session}/provider.ready", "w", encoding="utf-8") as stream:
    stream.write("ready\n")
server.handle_request()
PY
    docker run --rm --platform "$platform" \
        -v "$work/session:/session" \
        -v "$work/provider.py:/provider.py:ro" \
        -v "$binary:/out/freehand:ro" \
        "$image" bash -c '
            set -e
            python3 /provider.py /session >/session/provider.log 2>&1 &
            provider=$!
            for _ in $(seq 1 50); do
                [ -f /session/provider.ready ] && break
                sleep 0.1
            done
            if [ ! -f /session/provider.ready ]; then
                cat /session/provider.log >&2
                exit 1
            fi
            FREEHAND_FIXTURE_KEY=offline-fixture /out/freehand benchmark /session
            wait "$provider"
        '
    python3 - "$work/session" "$arch" <<'PY'
import json
import sys
from pathlib import Path

session = Path(sys.argv[1])
arch = sys.argv[2]
meta = json.loads((session / ".state/meta.json").read_text())
request = json.loads((session / "request.json").read_text())
headers = json.loads((session / "request_headers.json").read_text())
assert meta["status"] == "done", meta
assert meta["model_calls"] == 1, meta
assert (meta["input_tokens"], meta["output_tokens"]) == (10, 5), meta
assert abs(meta["cost_usd"] - 0.00035) < 1e-12, meta
assert (session / "log/result.md").read_text() == "# done\n\ncontainer complete\n"
assert request["stream"] is False, request
assert "prompt_cache_key" not in request, request
assert request["model"] == "gpt-6-astra", request
assert headers["authorization"] == "Bearer offline-fixture", headers
print(f"native container ok: {arch}")
PY
    rm -rf "$work"
}

case "$requested" in
    arm64) run_one aarch64 linux/arm64 ;;
    x86_64) run_one x86_64 linux/amd64 ;;
    both)
        run_one aarch64 linux/arm64
        run_one x86_64 linux/amd64
        ;;
    *) echo "usage: $0 [arm64|x86_64|both]" >&2; exit 2 ;;
esac
