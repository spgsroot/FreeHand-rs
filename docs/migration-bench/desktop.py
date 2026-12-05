import argparse
import http.client
import json
import math
import pathlib
import statistics
import subprocess
import tempfile
import time
import urllib.parse


def state(profile):
    try:
        return json.loads((profile / "web.json").read_text())
    except (OSError, ValueError):
        return {}


def rss(root, daemon):
    rows = {}
    children = {}
    raw = subprocess.check_output(["/bin/ps", "-ax", "-o", "pid=,ppid=,rss="], text=True)
    for line in raw.splitlines():
        pid, parent, kib = map(int, line.split())
        rows[pid] = kib
        children.setdefault(parent, []).append(pid)
    stack = [root]
    total = 0
    while stack:
        pid = stack.pop()
        total += rows.get(pid, 0)
        stack.extend(children.get(pid, ()))
    return rows.get(root, 0), rows.get(daemon, 0), total


def shutdown(record):
    if not record:
        return
    url = urllib.parse.urlsplit(record["url"])
    assert url.hostname == "127.0.0.1" and url.port
    client = http.client.HTTPConnection(url.hostname, url.port, timeout=3)
    try:
        client.request("POST", "/api/shutdown", b"{}", {
            "Authorization": "Bearer " + record["token"],
            "Content-Type": "application/json",
        })
        response = client.getresponse()
        response.read()
        if response.status != 200:
            raise RuntimeError(f"benchmark daemon refused shutdown: HTTP {response.status}")
    except ConnectionRefusedError:
        pass
    finally:
        client.close()


def measure(command, cli):
    with tempfile.TemporaryDirectory(prefix="freehand-desktop-pair-") as temp:
        root = pathlib.Path(temp)
        profile = root / "profile"
        env = {
            "HOME": temp,
            "TMPDIR": temp,
            "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
            "FREEHAND_HOME": str(profile),
            "FREEHAND_BIN": str(cli),
            "FREEHAND_DESKTOP_SMOKE": "1",
            "FREEHAND_WEB_IDLE_S": "30",
        }
        start = time.perf_counter()
        peak = (0, 0, 0)
        record = {}
        process = subprocess.Popen(command, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            while process.poll() is None:
                current = rss(process.pid, record.get("pid"))
                peak = tuple(max(x, y) for x, y in zip(peak, current))
                if not record:
                    record = state(profile)
                if time.perf_counter() - start > 20:
                    raise RuntimeError("desktop startup did not complete within 20 seconds")
                time.sleep(0.03)
            wall_ms = (time.perf_counter() - start) * 1000
            assert process.stdout is not None
            messages = [json.loads(line) for line in process.stdout.read().splitlines() if line.startswith(b"{")]
            assert process.returncode == 0 and messages, f"desktop smoke failed: exit {process.returncode}"
            report = messages[-1]
            assert report.get("page") and report.get("ready") and report.get("bridge") == "function"
            assert report.get("signedIn") and report.get("workspaceOverview")
            if "ipc" in report:
                assert report["ipc"]["done"] and report["ipc"]["ipcError"] is None
            assert all(peak), "did not observe the shell and its daemon"
            return dict(zip(("wall_ms", "shell_rss_mib", "daemon_rss_mib", "child_tree_rss_mib"), (
                round(wall_ms, 2), *(round(kib / 1024, 2) for kib in peak),
            )))
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            shutdown(record or state(profile))


def main():
    parser = argparse.ArgumentParser()
    for name in ("native_shell", "native_cli", "legacy_shell", "legacy_app", "legacy_cli"):
        parser.add_argument(name, type=lambda s: pathlib.Path(s).resolve(strict=True))
    parser.add_argument("--samples", type=int, default=12)
    parser.add_argument("--warmup", type=int, default=1)
    args = parser.parse_args()
    assert args.samples > 0 and args.warmup >= 0
    programs = {
        "rust_tauri": ([args.native_shell], args.native_cli),
        "python_electron": ([args.legacy_shell, args.legacy_app], args.legacy_cli),
    }
    measurements = {name: [] for name in programs}
    for index in range(-args.warmup, args.samples):
        order = list(programs)
        if index % 2:
            order.reverse()
        for name in order:
            result = measure(*programs[name])
            print(json.dumps({"sample": index, "implementation": name, **result}), flush=True)
            if index >= 0:
                measurements[name].append(result)
    summary = {}
    for name, rows in measurements.items():
        summary[name] = {}
        for metric in rows[0]:
            samples = sorted(row[metric] for row in rows)
            summary[name][metric] = {
                "p50": round(statistics.median(samples), 2),
                "p95": samples[math.ceil(0.95 * len(samples)) - 1],
            }
    print(json.dumps({"samples": args.samples, "warmup": args.warmup, "summary": summary}))


if __name__ == "__main__":
    main()
