#!/usr/bin/env python3
"""Bounded offline Chrome benchmark: startup, first rendered turn, server peak RSS and Chrome tree RSS/heap.

Native is the Rust binary; legacy is the frozen Python tree run through the frozen baseline venv. Both point at
one scripted localhost Responses fixture. Chrome uses a fresh temporary profile and background networking is
disabled by a temporary exec wrapper, so no personal profile or external service is used.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import selectors
import shlex
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from collections import defaultdict
from http.cookiejar import CookieJar
from pathlib import Path

LEGACY = Path(os.environ['FREEHAND_BENCH_LEGACY']).resolve()
PYTHON = Path(sys.executable)
sys.path[:0] = [str(LEGACY / 'src'), str(LEGACY / 'tests')]

from browser_ui import click, key  # noqa: E402
from fakes import FakeResponses, say  # noqa: E402
from test_web_e2e import CDPPage, _find_chrome  # noqa: E402

READY = {
    'native': "Boolean(window.freehandWasm && window.freehandWasm.ready && window.freehandComposer "
              "&& document.getElementById('app')) && typeof view !== 'undefined' && Boolean(view.overview)",
    'legacy': "document.readyState === 'complete' && Boolean(document.getElementById('app')) "
              "&& typeof view !== 'undefined' && Boolean(view.overview)",
}
REPLY = ("document.querySelectorAll('.you').length >= 1 "
         "&& document.querySelector('.say')?.textContent.includes('First rendered reply')")
IDLE = "typeof view !== 'undefined' && view.state && !view.state.busy"
WAIT = 30.0
OFFLINE_FLAGS = (
    '--disable-background-networking --disable-component-update --disable-domain-reliability '
    '--disable-sync --no-pings --disable-breakpad '
    '--disable-features=Translate,OptimizationHints,MediaRouter'
)


def environment(home: Path) -> dict[str, str]:
    return {
        'PATH': '/usr/bin:/bin:/usr/sbin:/sbin',
        'HOME': str(home),
        'FREEHAND_HOME': str(home),
        'PYTHONPATH': str(LEGACY / 'src'),
        'PYTHONDONTWRITEBYTECODE': '1',
        'LANG': 'en_US.UTF-8',
        'SHELL': '/bin/bash',
        'TERM': 'dumb',
        'NO_COLOR': '1',
    }


def request(opener, base: str, path: str = '', *, token: str | None = None, data=None):
    headers = {'Authorization': f'Bearer {token}'} if token else {}
    if data is not None:
        data = json.dumps(data).encode()
        headers['Content-Type'] = 'application/json'
    req = urllib.request.Request(base + path, data=data, headers=headers)
    with opener.open(req, timeout=10) as response:
        return response.read()


def wait_tcp(url: str, timeout: float = 15.0) -> None:
    authority = url.split('//', 1)[-1].split('/', 1)[0]
    host, port = authority.rsplit(':', 1)
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        try:
            with __import__('socket').create_connection((host, int(port)), timeout=0.2):
                return
        except OSError:
            time.sleep(0.02)
    raise AssertionError(f'no listener on {authority}')


class Server:
    def __init__(self, process, stdout, stderr, url: str, ready_ms: float):
        self.process = process
        self.stdout = stdout
        self.stderr = stderr
        self.url = url
        self.ready_ms = ready_ms
        base, token = url.split('/?token=', 1)
        self.base, self.token = base, token
        self.opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(CookieJar()))

    def stop(self) -> tuple[float, float]:
        start = time.perf_counter()
        try:
            self.process.send_signal(signal.SIGINT)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + 10
        usage = None
        while True:
            pid, status, resource = os.wait4(self.process.pid, os.WNOHANG)
            if pid:
                self.process.returncode = os.waitstatus_to_exitcode(status)
                usage = resource
                break
            if time.monotonic() > deadline:
                self.process.kill()
                pid, status, resource = os.wait4(self.process.pid, 0)
                self.process.returncode = os.waitstatus_to_exitcode(status)
                usage = resource
                break
            time.sleep(0.005)
        elapsed = (time.perf_counter() - start) * 1000
        self.stderr.seek(0)
        error = self.stderr.read().decode(errors='replace')
        self.stdout.close()
        self.stderr.close()
        if self.process.returncode != 0:
            raise AssertionError(f'server exited {self.process.returncode}: {error[:1000]}')
        assert usage is not None
        return usage.ru_maxrss / 1048576, elapsed


def start_server(impl: str, native: Path, home: Path, work: Path) -> Server:
    if impl == 'legacy':
        command = [str(PYTHON), '-m', 'freehand', 'web', '--port', '0', '--no-open', '--json']
    else:
        command = [str(native), 'web', '--json', '--no-open']
    stderr = tempfile.TemporaryFile()
    start = time.perf_counter()
    process = subprocess.Popen(command, cwd=work, env=environment(home), stdout=subprocess.PIPE, stderr=stderr)
    assert process.stdout is not None
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        assert selector.select(WAIT), f'{impl} server did not announce its address'
    line = process.stdout.readline()
    if not line.strip():
        stderr.seek(0)
        error = stderr.read().decode(errors='replace')
        process.kill()
        process.wait()
        raise AssertionError(f'{impl} server printed no address: {error[:1000]}')
    url = json.loads(line)['url']
    wait_tcp(url)
    ready_ms = (time.perf_counter() - start) * 1000
    return Server(process, process.stdout, stderr, url, ready_ms)


class ChromeTreeRss:
    """Samples resident sizes of the Chrome process and its descendants every interval."""

    def __init__(self, pid: int, interval: float = 0.05):
        self.pid = pid
        self.interval = interval
        self.peak = 0.0
        self.last = 0.0
        self.samples = 0
        self.stop = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self) -> None:
        while not self.stop.is_set():
            value = tree_rss(self.pid)
            if value is not None:
                self.last = value
                self.peak = max(self.peak, value)
                self.samples += 1
            self.stop.wait(self.interval)

    def finish(self) -> None:
        self.stop.set()
        self.thread.join(timeout=2)


def tree_rss(root: int) -> float | None:
    try:
        output = subprocess.run(['ps', '-axo', 'pid=,ppid=,rss='], capture_output=True, text=True, timeout=2)
    except (OSError, subprocess.SubprocessError):
        return None
    children = defaultdict(list)
    resident = {}
    for line in output.stdout.splitlines():
        parts = line.split()
        if len(parts) < 3:
            continue
        try:
            pid, ppid, rss = int(parts[0]), int(parts[1]), int(parts[2])
        except ValueError:
            continue
        children[ppid].append(pid)
        resident[pid] = rss
    total = 0
    pending = [root]
    seen = set()
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        total += resident.get(pid, 0)
        pending.extend(children.get(pid, ()))
    return total / 1024


def heap_counters(page) -> dict[str, float]:
    heap = page.call('Runtime.getHeapUsage')
    dom = page.call('Memory.getDOMCounters')
    metrics = page.call('Performance.getMetrics')['metrics']
    names = {row['name']: row['value'] for row in metrics}
    return {
        'heap_used_mib': heap['usedSize'] / 1048576,
        'heap_total_mib': heap['totalSize'] / 1048576,
        'js_heap_used_mib': names.get('JSHeapUsedSize', 0) / 1048576,
        'dom_nodes': dom.get('nodes', 0),
        'documents': dom.get('documents', 0),
    }


def enter_text(page, text: str) -> None:
    for _ in range(3):
        click(page, '#input')
        page.call('Input.insertText', {'text': text})
        if page.eval("document.getElementById('input').value") == text:
            return
    raise AssertionError('the composer did not take the benchmark text')


def make_chrome_wrapper(directory: Path) -> Path:
    real = _find_chrome()
    if not real:
        raise AssertionError('Chrome/Chromium not installed; set FREEHAND_CHROME')
    path = directory / 'chrome-offline'
    path.write_text(f'#!/bin/sh\nexec {shlex.quote(real)} {OFFLINE_FLAGS} "$@"\n')
    path.chmod(0o755)
    return path


def measure(impl: str, native: Path, chrome: Path) -> dict:
    with tempfile.TemporaryDirectory(prefix=f'freehand-browser-{impl}-') as tmp:
        root = Path(tmp)
        home, work = root / 'home', root / 'work'
        home.mkdir()
        work.mkdir()
        (home / 'auth.json').write_text(json.dumps({'api_keys': {'OPENAI_API_KEY': 'sk-fixture-not-real'}}))
        provider = FakeResponses([[say('First **rendered** reply.')]])
        (home / 'config.json').write_text(json.dumps({
            'provider': 'openai-responses', 'api_base': provider.url, 'model': 'fixture-model',
            'session_titles': 'off',
        }))
        server = None
        page = None
        sampler = None
        try:
            server = start_server(impl, native, home, work)
            server_ready_ms = server.ready_ms
            request(server.opener, server.base, '/api/state', token=server.token)
            request(server.opener, server.base, '/api/trust', token=server.token,
                    data={'cwd': str(work), 'trusted': True})
            chrome_start = time.perf_counter()
            page = CDPPage(str(chrome))
            boot_ms = (time.perf_counter() - chrome_start) * 1000
            sampler = ChromeTreeRss(page.proc.pid)
            page.call('Performance.enable')
            navigate_start = time.perf_counter()
            page.navigate(server.url)
            page.wait_for(READY[impl], timeout=WAIT)
            page_ms = (time.perf_counter() - navigate_start) * 1000
            ready = heap_counters(page)
            ready_rss = tree_rss(page.proc.pid)
            enter_text(page, 'say hi')
            page.wait_for("document.getElementById('input').value === 'say hi'", timeout=5)
            turn_start = time.perf_counter()
            key(page, 'Enter')
            page.wait_for(REPLY, timeout=WAIT)
            reply_ms = (time.perf_counter() - turn_start) * 1000
            turn = heap_counters(page)
            turn_rss = tree_rss(page.proc.pid)
            page.wait_for(IDLE, timeout=WAIT)
            idle_ms = (time.perf_counter() - turn_start) * 1000
            if len(provider.requests) != 1:
                for index, body in enumerate(provider.requests):
                    items = body.get('input') or []
                    print('REQUEST', impl, index, [item.get('type') for item in items][-8:],
                          json.dumps(items[-1] if items else {})[:600], flush=True)
            assert len(provider.requests) == 1, (
                f'{impl}: {len(provider.requests)} provider requests {provider.paths}'
            )
            assert 'say hi' in json.dumps(provider.requests[0]), f'{impl}: request has no turn text'
            assert not page.exceptions, page.exceptions
            console_errors = len(page.console_errors)
            sampler.finish()
            page.close()
            page = None
            server_rss, close_ms = server.stop()
            server = None
            return {
                'impl': impl,
                'server_ready_ms': round(server_ready_ms, 2),
                'chrome_boot_ms': round(boot_ms, 2),
                'page_ready_ms': round(page_ms, 2),
                'startup_ms': round(boot_ms + page_ms, 2),
                'reply_ms': round(reply_ms, 2),
                'idle_ms': round(idle_ms, 2),
                'server_peak_rss_mib': round(server_rss, 2),
                'server_close_ms': round(close_ms, 2),
                'chrome_peak_tree_rss_mib': round(sampler.peak, 2),
                'chrome_ready_tree_rss_mib': round(ready_rss or 0.0, 2),
                'chrome_turn_tree_rss_mib': round(turn_rss or 0.0, 2),
                'chrome_rss_samples': sampler.samples,
                'heap_ready_used_mib': round(ready['heap_used_mib'], 2),
                'heap_turn_used_mib': round(turn['heap_used_mib'], 2),
                'heap_turn_total_mib': round(turn['heap_total_mib'], 2),
                'js_heap_turn_used_mib': round(turn['js_heap_used_mib'], 2),
                'dom_nodes_ready': ready['dom_nodes'],
                'dom_nodes_turn': turn['dom_nodes'],
                'documents_turn': turn['documents'],
                'provider_requests': len(provider.requests),
                'console_errors': console_errors,
            }
        finally:
            if sampler is not None:
                sampler.finish()
            if page is not None:
                page.close()
            if server is not None:
                try:
                    server.stop()
                except Exception:
                    pass
            provider.close()

def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument('native', type=Path)
    parser.add_argument('--samples', type=int, default=1)
    parser.add_argument('--warmup', type=int, default=0)
    parser.add_argument('--impl', choices=('native', 'legacy', 'both'), default='both')
    parser.add_argument('--chrome', type=Path)
    args = parser.parse_args()
    assert sys.platform == 'darwin', 'ru_maxrss is bytes on macOS; adapt the conversion elsewhere'
    assert args.samples > 0
    with tempfile.TemporaryDirectory(prefix='freehand-chrome-wrapper-') as wrapper_dir:
        chrome = args.chrome or make_chrome_wrapper(Path(wrapper_dir))
        implementations = ('native', 'legacy') if args.impl == 'both' else (args.impl,)
        rows = {impl: [] for impl in implementations}
        for index in range(-args.warmup, args.samples):
            order = implementations if index % 2 == 0 else tuple(reversed(implementations))
            for impl in order:
                metrics = measure(impl, args.native.resolve(), chrome)
                if index >= 0:
                    rows[impl].append(metrics)
                    print(json.dumps({'sample': index, **metrics}), flush=True)
        summary = {}
        for impl, measured in rows.items():
            summary[impl] = {}
            for metric in measured[0]:
                if metric == 'impl':
                    continue
                values = sorted(row[metric] for row in measured)
                summary[impl][metric] = {
                    'p50': round(statistics.median(values), 2),
                    'p95': round(values[math.ceil(0.95 * len(values)) - 1], 2),
                    'min': round(values[0], 2),
                    'max': round(values[-1], 2),
                }
        print(json.dumps({'samples': args.samples, 'warmup': args.warmup,
                          'load': os.getloadavg(), 'results': summary}, indent=2))


if __name__ == '__main__':
    main()
