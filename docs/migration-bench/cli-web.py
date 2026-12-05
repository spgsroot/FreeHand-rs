#!/usr/bin/env python3
"""Paired CLI/web run against the frozen legacy tree and a supplied Rust binary, on macOS."""
import argparse
import importlib.util
import json
import math
import os
import selectors
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from http.cookiejar import CookieJar
from pathlib import Path

LEGACY = Path(os.environ['FREEHAND_BENCH_LEGACY']).resolve()
SPEC = importlib.util.spec_from_file_location('legacy_fakes', LEGACY / 'tests' / 'fakes.py')
assert SPEC is not None and SPEC.loader is not None
FAKES = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(FAKES)
PYTHON = Path(sys.executable)
SCENARIOS = ('cli_version', 'headless_turn', 'web_turn')


def environment(home):
    return {'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'HOME': str(home), 'FREEHAND_HOME': str(home),
            'PYTHONPATH': str(LEGACY / 'src'), 'PYTHONDONTWRITEBYTECODE': '1', 'LANG': 'en_US.UTF-8',
            'SHELL': '/bin/bash', 'TERM': 'dumb', 'NO_COLOR': '1'}


def request(opener, base, path='', *, token=None, data=None):
    headers = {'Authorization': f'Bearer {token}'} if token else {}
    if data is not None:
        data = json.dumps(data).encode()
        headers['Content-Type'] = 'application/json'
    req = urllib.request.Request(base + path, data=data, headers=headers)
    with opener.open(req, timeout=10) as res:
        return res.read()


def web_turn(process, work, start):
    with selectors.DefaultSelector() as selector:
        selector.register(process.stdout, selectors.EVENT_READ)
        assert selector.select(10), 'web process did not announce its address'
    url = json.loads(process.stdout.readline())['url']
    ready = time.perf_counter() - start
    base, token = url.split('/?token=', 1)
    opener = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(CookieJar()))
    page_start = time.perf_counter()
    assert b'Freehand' in request(opener, url)
    page = time.perf_counter() - page_start
    assert 'version' in json.loads(request(opener, base, '/api/state'))
    request(opener, base, '/api/trust', token=token, data={'cwd': str(work), 'trusted': True})
    session = json.loads(request(opener, base, '/api/sessions', token=token, data={}))['id']
    prefix = f'/api/sessions/{session}'
    events, errors = [], []
    hello, idle = threading.Event(), threading.Event()

    def read_events():
        req = urllib.request.Request(base + prefix + '/events', headers={'Authorization': f'Bearer {token}'})
        try:
            with urllib.request.urlopen(req, timeout=10) as response:
                for line in response:
                    if not line.startswith(b'data: '):
                        continue
                    event = json.loads(line[6:])
                    events.append(event)
                    if event.get('type') == 'hello':
                        hello.set()
                    if event.get('type') == 'idle':
                        break
        except (OSError, ValueError) as error:
            errors.append(error)
        finally:
            idle.set()

    reader = threading.Thread(target=read_events, daemon=True)
    reader.start()
    assert hello.wait(10) and not errors, errors
    turn_start = time.perf_counter()
    request(opener, base, prefix + '/message', token=token, data={'text': 'say hi'})
    assert idle.wait(10) and not errors, errors
    turn = time.perf_counter() - turn_start
    reader.join()
    kinds = [event.get('type') for event in events]
    assert {'hello', 'tool_end', 'idle'} <= set(kinds), kinds
    assert any(event.get('type') == 'turn_end' and event.get('status') in ('replied', 'done') for event in events)
    process.send_signal(signal.SIGINT)
    return {'ready_ms': ready * 1000, 'page_ms': page * 1000, 'turn_ms': turn * 1000}


def measure(command, scenario):
    with tempfile.TemporaryDirectory(prefix='freehand-paired-') as tmp, tempfile.TemporaryFile() as output, \
            tempfile.TemporaryFile() as error:
        root = Path(tmp).resolve()
        home, work = root / 'home', root / 'work'
        home.mkdir()
        work.mkdir()
        provider = None
        process = None
        try:
            if scenario != 'cli_version':
                provider = FAKES.FakeResponses([[FAKES.call('bash', 1, command='echo hi')], [FAKES.say('done')]])
            if scenario == 'cli_version':
                args = ['--version']
            elif scenario == 'headless_turn':
                assert provider is not None
                args = ['-p', 'say hi', '--provider', 'openai-responses', '--api-base', provider.url,
                        '--model', 'fake-model']
            else:
                assert provider is not None
                args = ['web', '--port', '0', '--no-open', '--json']
                (home / 'config.json').write_text(json.dumps({'provider': 'openai-responses',
                                                            'api_base': provider.url, 'session_titles': 'off'}))
            start = time.perf_counter()
            process = subprocess.Popen([*command, *args], cwd=work, env=environment(home), stderr=error,
                                       stdout=subprocess.PIPE if scenario == 'web_turn' else output)
            phases = web_turn(process, work, start) if scenario == 'web_turn' else {}
            end = time.monotonic() + 10
            while True:
                pid, status, usage = os.wait4(process.pid, os.WNOHANG)
                if pid:
                    break
                assert time.monotonic() < end, f'{scenario} process did not exit'
                time.sleep(0.001)
            wall = time.perf_counter() - start
            process.returncode = os.waitstatus_to_exitcode(status)
            error.seek(0)
            assert process.returncode == 0, error.read().decode(errors='replace')
            if scenario != 'web_turn':
                output.seek(0)
                text = output.read().decode().strip()
                assert text == ('freehand 0.1.2' if provider is None else 'done'), text
            if provider is not None:
                assert len(provider.requests) == 2, len(provider.requests)
                content = json.dumps(provider.requests[1]['input'])
                assert 'function_call_output' in content and 'hi\\n[exit 0' in content, content
            return {'wall_ms': wall * 1000, 'cpu_ms': (usage.ru_utime + usage.ru_stime) * 1000,
                    'peak_rss_mib': usage.ru_maxrss / 1048576, **phases}
        finally:
            if process is not None:
                if process.returncode is None:
                    process.kill()
                    process.wait()
                if process.stdout:
                    process.stdout.close()
            if provider is not None:
                provider.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('native', type=Path)
    parser.add_argument('--samples', type=int, default=20)
    parser.add_argument('--scenario', choices=SCENARIOS, action='append')
    args = parser.parse_args()
    assert sys.platform == 'darwin', 'ru_maxrss is bytes on macOS; adapt conversion for Linux'
    commands = {'python': [str(PYTHON), '-m', 'freehand'], 'rust': [str(args.native.resolve())]}
    scenarios = args.scenario or SCENARIOS
    rows = {name: {implementation: [] for implementation in commands} for name in scenarios}
    for i in range(-1, args.samples):
        for name in scenarios:
            for implementation in (tuple(commands) if i % 2 == 0 else tuple(reversed(commands))):
                metrics = measure(commands[implementation], name)
                if i >= 0:
                    rows[name][implementation].append(metrics)
                print(json.dumps({'sample': i, 'scenario': name, 'implementation': implementation, **metrics}), flush=True)
    summary = {}
    for name, result in rows.items():
        summary[name] = {}
        for implementation, measured in result.items():
            summary[name][implementation] = {}
            for metric in measured[0]:
                values = sorted(row[metric] for row in measured)
                summary[name][implementation][metric] = {
                    'p50': round(statistics.median(values), 2),
                    'p95': round(values[math.ceil(0.95 * len(values)) - 1], 2),
                }
    print(json.dumps({'samples_per_implementation': args.samples, 'load': os.getloadavg(), 'results': summary}, indent=2))


if __name__ == '__main__':
    main()
