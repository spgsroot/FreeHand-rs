#!/usr/bin/env python3
"""Synthetic `freehand` CLI for the desktop shell tests and smoke.

`web --background --json` starts a detached loopback server and prints the same one JSON line
the real CLI prints. The server records the shell's replay/shutdown calls so tests can assert
the daemon lifecycle without a model, credentials, or the Python package.
"""
from __future__ import annotations

import http.server
import json
import os
import secrets
import subprocess
import sys
import threading
import time
import urllib.request

STATE_DIR = os.environ.get("FREEHAND_FIXTURE_STATE", "")
SERVER = os.path.join(STATE_DIR, "server.json") if STATE_DIR else ""
BUSY = os.path.join(STATE_DIR, "busy") if STATE_DIR else ""
CALLS = os.path.join(STATE_DIR, "state-calls.jsonl") if STATE_DIR else ""
TOKEN = secrets.token_urlsafe(24)

PAGE = """<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Freehand</title></head>
<body>
<div id="app">
  <div class="head-tools"><button type="button">one</button></div>
  <div class="workspace-menu icon"></div>
</div>
<script>
  const view = {overview: {}};
  window.__freehandFixtureLoaded = true;
</script>
</body></html>
"""


def fail(message: str) -> int:
    print(message, file=sys.stderr, flush=True)
    return 1


def read_state() -> dict | None:
    try:
        with open(SERVER, encoding="utf-8") as file:
            state = json.load(file)
        return state if isinstance(state, dict) and state.get("url") and state.get("token") else None
    except (OSError, ValueError):
        return None


def request(state: dict, path: str, body: dict | None = None) -> dict | None:
    data = json.dumps(body).encode() if body is not None else None
    headers = {"Authorization": f"Bearer {state['token']}", "Accept": "application/json"}
    if data is not None:
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(state["url"].split("/?", 1)[0] + path, data=data,
                                     headers=headers, method="POST" if data is not None else "GET")
    try:
        with urllib.request.urlopen(request, timeout=1) as response:
            return json.loads(response.read() or b"{}")
    except Exception:
        return None


def write_state(url: str) -> None:
    os.makedirs(STATE_DIR, exist_ok=True)
    with open(SERVER + ".tmp", "w", encoding="utf-8") as file:
        json.dump({"url": url, "token": TOKEN, "pid": os.getpid()}, file)
    os.chmod(SERVER + ".tmp", 0o600)
    os.replace(SERVER + ".tmp", SERVER)


def serve() -> int:
    if not STATE_DIR:
        return fail("FREEHAND_FIXTURE_STATE is required")
    handler = Handler
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    server.daemon_threads = True
    url = f"http://127.0.0.1:{server.server_address[1]}/?token={TOKEN}"
    write_state(url)
    try:
        server.serve_forever(poll_interval=0.05)
    finally:
        server.server_close()
        try:
            os.remove(SERVER)
        except OSError:
            pass
    return 0


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args) -> None:
        pass

    def authorized(self) -> bool:
        return self.headers.get("Authorization") == f"Bearer {TOKEN}"

    def reply(self, status: int, body: dict | bytes) -> None:
        payload = body if isinstance(body, bytes) else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self) -> None:
        path = self.path.split("?", 1)[0]
        if path == "/":
            payload = PAGE.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        if not self.authorized():
            return self.reply(403, {"error": "forbidden"})
        if path == "/api/ping":
            return self.reply(200, {"build": "fixture", "version": "fixture",
                                    "busy": os.path.exists(BUSY), "pid": os.getpid()})
        if path == "/api/debug":
            return self.reply(200, {"pid": os.getpid(), "calls": os.path.exists(CALLS)})
        return self.reply(404, {"error": "not found"})

    def do_POST(self) -> None:
        path = self.path.split("?", 1)[0]
        length = int(self.headers.get("Content-Length") or "0")
        body = self.rfile.read(length) if length else b""
        if not self.authorized():
            return self.reply(403, {"error": "forbidden"})
        if path == "/api/shutdown":
            self.reply(200, {"ok": True})
            threading.Thread(target=self.server.shutdown, daemon=True).start()
            return
        if path == "/api/workbench/state":
            try:
                parsed = json.loads(body or b"{}")
            except ValueError:
                return self.reply(400, {"error": "invalid json"})
            with open(CALLS, "a", encoding="utf-8") as file:
                file.write(json.dumps(parsed, sort_keys=True) + "\n")
            return self.reply(200, {"ok": True})
        return self.reply(404, {"error": "not found"})


def background() -> int:
    if not STATE_DIR:
        return fail("FREEHAND_FIXTURE_STATE is required")
    state = read_state()
    if state and request(state, "/api/ping") is not None:
        print(json.dumps({"url": state["url"], "version": "fixture", "reused": True, "stale": False}),
              flush=True)
        return 0
    try:
        os.remove(SERVER)
    except OSError:
        pass
    child = subprocess.Popen(
        [sys.executable, os.path.abspath(__file__), "_serve"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        start_new_session=True, close_fds=True,
    )
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        state = read_state()
        if state:
            stale = os.environ.get("FREEHAND_FIXTURE_STALE") == "1"
            print(json.dumps({"url": state["url"], "version": "fixture", "reused": False,
                              "stale": stale}), flush=True)
            return 0
        if child.poll() is not None:
            return fail(f"the fixture server exited with status {child.returncode}")
        time.sleep(0.02)
    return fail("the fixture server did not start")


def main() -> int:
    args = sys.argv[1:]
    if args[:1] == ["_serve"]:
        return serve()
    if args[:1] != ["web"] or "--background" not in args or "--json" not in args:
        return fail("usage: fake-freehand web --background --json")
    return background()


if __name__ == "__main__":
    sys.exit(main())
