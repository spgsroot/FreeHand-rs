"""Offline Harbor host contract for the built `freehand_harbor` extension.

Runs the real `freehand.integrations.harbor:FreehandAgent` against fake Harbor modules and a
fake container whose filesystem is a temporary directory. No Harbor package, network, model or
live benchmark is involved.

Usage (the runner script builds the extension and sets PYTHONPATH):
    python3.12 crates/freehand-harbor/tests/host_contract.py
"""

from __future__ import annotations

import asyncio
import hashlib
import json
import logging
import os
import shutil
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURES = HERE / "fixtures"
FREEHAND_SRC = HERE.parent / "python"
INSTALLED = os.environ.get("FREEHAND_HARBOR_INSTALLED") == "1"
REAL_HARBOR = os.environ.get("FREEHAND_HARBOR_REAL") == "1"
if not INSTALLED and str(FREEHAND_SRC) not in sys.path:
    sys.path.append(str(FREEHAND_SRC))

from harbor.agents.base import BaseAgent           # noqa: E402
from harbor.models.agent.context import AgentContext  # noqa: E402
import freehand  # noqa: E402
from freehand.integrations.harbor import FreehandAgent  # noqa: E402

import freehand_harbor                             # noqa: E402
from freehand_harbor import _native                # noqa: E402
try:
    import freehand_harbor_assets                  # noqa: E402
except ImportError:                                # source checkout: the wheel asset package is absent
    freehand_harbor_assets = None


class Result:
    def __init__(self, stdout: str = "", stderr: str = "", return_code: int = 0):
        self.stdout = stdout
        self.stderr = stderr
        self.return_code = return_code


class HostBoom(RuntimeError):
    """A host-side failure whose exact type must survive the native bridge."""


class FakeEnvironment:
    """Just enough of harbor.environments.base.BaseEnvironment, backed by a temp directory."""

    def __init__(self, root: Path, arch: str = "x86_64"):
        self.home = root / "home"
        self.home.mkdir(parents=True)
        self.arch = arch
        self.fail_probe = False
        self.fail_install = False
        self.fail_stage = False
        self.raise_exec: BaseException | None = None
        self.benchmark_gate: asyncio.Event | None = None
        self.benchmark_started = asyncio.Event()
        self.downloaded: list[tuple[str, str]] = []
        self.meta_reads = 0
        self.uploaded: list[tuple[str, str]] = []
        self.commands: list[tuple[str, str | None, dict | None]] = []
        self.seen_config: dict | None = None
        self.seen_task = ""

    async def exec(self, command: str, cwd: str | None = None, env: dict | None = None, **kwargs):
        if self.raise_exec is not None:
            raise self.raise_exec
        self.commands.append((command, cwd, env))
        if command == "id -un 2>/dev/null || id -u":
            return Result("bench-user\n")
        if command == "uname -m":
            return Result(self.arch + "\n")
        if command.startswith("sh -c ") and "mkdir -p" in command and "exit 0" in command:
            if self.fail_probe:
                return Result("", "root probe refused", 1)
        if self.fail_stage and command.startswith("rm -rf ") and "mkdir -p" in command:
            return Result("", "stage exploded", 1)
        if ".state/meta.json" in command:
            self.meta_reads += 1
        if " benchmark " in command:
            session = Path(env["FREEHAND_SESSION"])
            assert cwd == str(session) or cwd == session, (cwd, session)
            self.seen_config = json.loads((session / "config.json").read_text())
            self.seen_task = (session / "task.md").read_text()
            if self.benchmark_gate is not None:
                self.benchmark_started.set()
                await self.benchmark_gate.wait()
        if self.fail_install and command.startswith("set -e; cd "):
            return Result("", "install exploded", 1)
        merged = {**os.environ, "HOME": str(self.home), "PATH": os.environ.get("PATH", "/usr/bin:/bin")}
        merged.update(env or {})
        proc = subprocess.run(["sh", "-c", command], cwd=cwd, env=merged, capture_output=True, text=True)
        return Result(proc.stdout, proc.stderr, proc.returncode)

    async def upload_file(self, source_path, target_path: str):
        source = Path(source_path)
        target = Path(target_path)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source, target)
        self.uploaded.append((str(source), str(target)))

    async def download_dir(self, source_dir: str, target_dir):
        self.downloaded.append((str(source_dir), str(target_dir)))
        target = Path(target_dir)
        if target.exists():
            shutil.rmtree(target)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(source_dir, target)


@contextmanager
def clean_contract_env():
    keys = ["FREEHAND_HARBOR_BIN", "FREEHAND_HARBOR_BIN_X86_64", "FREEHAND_HARBOR_BIN_AARCH64",
            "FREEHAND_HARBOR_BIN_DIR"]
    saved = {key: os.environ.pop(key) for key in keys if key in os.environ}
    try:
        yield
    finally:
        for key in keys:
            os.environ.pop(key, None)
        os.environ.update(saved)


def make_bin_dir(root: Path) -> Path:
    directory = root / "bin"
    directory.mkdir()
    for arch in ("x86_64", "aarch64"):
        shutil.copy2(FIXTURES / f"freehand-linux-{arch}", directory / f"freehand-linux-{arch}")
    return directory


def make_agent(tmp: Path, **kwargs):
    logs = tmp / "logs" / "agent"
    logs.mkdir(parents=True)
    overrides = {
        "session_root": str(tmp / "session dir"),
        "reasoning_effort": "high",
        "api_base": "http://127.0.0.1:8080/t/job-7/v1",
        "max_turns": "3",
    }
    overrides.update(kwargs)
    return FreehandAgent(logs, model_name="gw/gpt-6-astra", logger=logging.getLogger("host-contract"),
                         skip_model_parsing=True, **overrides)


def assert_import_and_capabilities() -> None:
    assert Path(_native.__file__).suffix in (".so", ".dylib", ".pyd"), _native.__file__
    assert issubclass(FreehandAgent, BaseAgent)
    assert FreehandAgent.name() == "freehand"
    assert FreehandAgent.capabilities.reasoning_effort is True
    assert FreehandAgent.__module__ == "freehand.integrations.harbor"
    if REAL_HARBOR:
        import harbor
        assert harbor.__version__ == "0.28.0", harbor.__version__
        FreehandAgent.preflight(kwargs={"reasoning_effort": "high"})
    if INSTALLED:
        root = Path(freehand.__file__).resolve().parent
        assert root.name == "freehand", root
        assert not (root / "runtime").exists(), "the wheel must not ship a Python runtime"
        assert freehand.__version__ == freehand_harbor.__version__ == "0.1.2"


async def exercise(arch: str = "x86_64") -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        bin_dir = make_bin_dir(tmp)
        environment = FakeEnvironment(tmp / "container", arch=arch)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(bin_dir)
        agent = make_agent(tmp)
        context = AgentContext()
        await agent.setup(environment)
        await agent.run("Do the thing.\n", environment, context)

        config = environment.seen_config
        assert config["stream"] is False
        assert config["prompt_cache_key"] is False
        assert config["auth"] == "api_key"
        assert config["pricing_per_token"] == {"input": 1e-5, "cached_input": 1e-6, "output": 5e-5}
        assert config["model"] == "gpt-6-astra"
        assert config["reasoning_effort"] == "high"
        assert config["api_base"] == "http://127.0.0.1:8080/t/job-7/v1"
        assert config["max_turns"] == 3
        assert "session_root" not in config
        assert "cwd: /app (the task's container; you are bench-user)" in environment.seen_task
        assert environment.seen_task.endswith("Do the thing.\n")

        targets = [remote for _, remote in environment.uploaded]
        root = str(agent._core.root)
        assert targets == [
            f"{root}.stage/freehand",
            f"{root}.stage/prompt.md",
            f"{root}.stage/config.json",
            f"{root}.stage/task.md",
        ], targets
        run_commands = [(cmd, cwd, env) for cmd, cwd, env in environment.commands if " benchmark " in cmd]
        assert len(run_commands) == 1
        command, cwd, env = run_commands[0]
        assert command == f"'{root}/bin/freehand' benchmark '{root}'"
        assert cwd == root
        assert env == {"FREEHAND_SESSION": root}

        assert context.n_input_tokens == 123
        assert context.n_cache_tokens == 7
        assert context.n_output_tokens == 45
        assert context.cost_usd == 0.125
        assert context.metadata["harness"] == "freehand"
        assert context.metadata["version"] == freehand.__version__
        assert context.metadata["turn"] == 2
        assert context.metadata["status"] == "done"
        assert "t0" not in context.metadata
        assert isinstance(context.metadata["run_elapsed_s"], float)
        assert context.metadata["logs"] == str(tmp / "logs" / "agent" / "harness")

        downloaded = tmp / "logs" / "agent" / "harness"
        assert (downloaded / ".state" / "meta.json").is_file()
        assert arch in (downloaded / "log" / "arch.txt").read_text()
        assert not (tmp / "session dir.stage").exists()


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


async def assets_contract(arch: str) -> None:
    """The wheel's pinned Linux CLI is what `prepare()` stages, before any env override."""
    with clean_contract_env(), tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        assets = Path(freehand_harbor_assets.__file__).resolve().parent
        manifest = json.loads((assets / "manifest.json").read_text())
        entry = manifest["targets"][arch]
        assert manifest["version"] == freehand.__version__ == freehand_harbor.__version__
        revision = manifest["source_revision"]
        assert len(revision) == 40 and all(c in "0123456789abcdef" for c in revision), revision
        pin = json.loads((Path(freehand_harbor.__file__).resolve().parent.parent / "native.json").read_text())
        if pin.get("source_revision"):
            assert revision == pin["source_revision"], pin["source_revision"]
        assert entry["file"] == f"freehand-linux-{arch}"
        assert arch in entry["triple"] and entry["triple"].endswith("-unknown-linux-gnu")
        agent = make_agent(tmp)
        agent._core.set_arch(arch)
        agent._core.prepare("Do the thing.")
        try:
            local, remote = agent._core.uploads()[0]
            assert remote == f"{agent._core.root}.stage/freehand"
            source = Path(agent._core.binary).resolve()
            assert source.parent == (assets / "bin").resolve(), source
            assert source.name == entry["file"]
            assert sha256(source) == entry["sha256"]
            assert source.read_bytes()[:4] == b"\x7fELF"
            assert sha256(Path(local)) == entry["sha256"]
        finally:
            agent._core.cleanup_stage()


async def stage_failure() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(make_bin_dir(tmp))
        environment = FakeEnvironment(tmp / "container")
        environment.fail_stage = True
        agent = make_agent(tmp)
        await agent.setup(environment)
        try:
            await agent.run("Do the thing.", environment, AgentContext())
        except RuntimeError as error:
            assert "could not create the upload stage" in str(error), error
        else:
            raise AssertionError("stage failure did not propagate")
        assert not (tmp / "session dir.stage").exists()


async def host_exception() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        environment = FakeEnvironment(tmp / "container")
        environment.raise_exec = HostBoom("host refused")
        agent = make_agent(tmp)
        try:
            await agent.setup(environment)
        except HostBoom as error:
            assert str(error) == "host refused", error
        else:
            raise AssertionError("host exception did not propagate")


async def cancellation() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(make_bin_dir(tmp))
        environment = FakeEnvironment(tmp / "container")
        environment.benchmark_gate = asyncio.Event()
        agent = make_agent(tmp)
        await agent.setup(environment)
        task = asyncio.create_task(agent.run("Do the thing.", environment, AgentContext()))
        await asyncio.wait_for(environment.benchmark_started.wait(), 10)
        task.cancel()
        try:
            await task
        except asyncio.CancelledError:
            pass
        else:
            raise AssertionError("cancellation did not propagate")
        assert environment.downloaded, "the harness dir must still be downloaded after cancellation"
        assert not (tmp / "session dir.stage").exists()


async def close_and_cleanup_diagnostics() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(make_bin_dir(tmp))
        environment = FakeEnvironment(tmp / "container")
        agent = make_agent(tmp)
        await agent.setup(environment)

        flow = agent._core.run("Do the thing.", environment, AgentContext())
        pending = flow.send(None)
        staged = Path(agent._core.uploads()[0][0])
        assert staged.is_file()
        flow.close()
        await asyncio.sleep(0)
        assert pending.cancelled()
        assert not staged.parent.exists()

        records = []

        class Capture(logging.Handler):
            def emit(self, record):
                records.append(record)

        async def fail_download(*_):
            raise HostBoom("download interrupted")

        handler = Capture()
        logger = logging.getLogger("freehand.harbor")
        logger.addHandler(handler)
        environment.download_dir = fail_download
        try:
            await agent.run("Do the thing.", environment, AgentContext())
        finally:
            logger.removeHandler(handler)
        receipt, = (record for record in records if "could not download" in record.getMessage())
        assert receipt.exc_info is not None
        assert isinstance(receipt.exc_info[1], HostBoom) and receipt.exc_info[2] is not None


async def polling() -> None:
    real_sleep = asyncio.sleep

    async def fast_sleep(delay, result=None):
        return await real_sleep(0.005 if delay == 60 else delay, result)

    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(make_bin_dir(tmp))
        environment = FakeEnvironment(tmp / "container")
        agent = make_agent(tmp)
        await agent.setup(environment)
        context = AgentContext()
        asyncio.sleep = fast_sleep
        try:
            original = environment.exec

            async def slow_benchmark(command, cwd=None, env=None, **kwargs):
                if " benchmark " in command:
                    await real_sleep(0.05)
                return await original(command, cwd=cwd, env=env, **kwargs)

            environment.exec = slow_benchmark
            await agent.run("Do the thing.", environment, context)
            reads = environment.meta_reads
            assert reads >= 2, reads
            await real_sleep(0.05)
            assert environment.meta_reads == reads, "the meta poller must stop with the run"
        finally:
            asyncio.sleep = real_sleep
        assert context.n_input_tokens == 123


async def install_failure() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(make_bin_dir(tmp))
        environment = FakeEnvironment(tmp / "container")
        environment.fail_install = True
        agent = make_agent(tmp)
        await agent.setup(environment)
        try:
            await agent.run("Do the thing.", environment, AgentContext())
        except RuntimeError as error:
            assert "could not install" in str(error), error
        else:
            raise AssertionError("install failure did not propagate")


async def missing_binary() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        empty = tmp / "empty-bin"
        empty.mkdir()
        os.environ["FREEHAND_HARBOR_BIN_DIR"] = str(empty)
        agent = make_agent(tmp)
        environment = FakeEnvironment(tmp / "container")
        await agent.setup(environment)
        try:
            await agent.run("Do the thing.", environment, AgentContext())
        except RuntimeError as error:
            assert "no Linux x86_64 binary staged" in str(error), error
            assert "FREEHAND_HARBOR_BIN_DIR" in str(error), error
        else:
            raise AssertionError("missing binary did not propagate")


async def unwritable_root() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        environment = FakeEnvironment(tmp / "container")
        environment.fail_probe = True
        agent = make_agent(tmp)
        try:
            await agent.setup(environment)
        except RuntimeError as error:
            assert "no writable harness root" in str(error), error
        else:
            raise AssertionError("unwritable root did not propagate")


async def unsupported_arch() -> None:
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        environment = FakeEnvironment(tmp / "container", arch="riscv64")
        agent = make_agent(tmp)
        try:
            await agent.setup(environment)
        except RuntimeError as error:
            assert "unsupported container architecture" in str(error), error
        else:
            raise AssertionError("unsupported architecture did not propagate")


async def main() -> None:
    assert_import_and_capabilities()
    with clean_contract_env():
        await exercise("x86_64")
        await exercise("aarch64")
        if INSTALLED:
            await assets_contract("x86_64")
            await assets_contract("aarch64")
        await stage_failure()
        await host_exception()
        await cancellation()
        await close_and_cleanup_diagnostics()
        await polling()
        await install_failure()
        if not INSTALLED:
            await missing_binary()
        await unwritable_root()
        await unsupported_arch()
    flavor = "real-harbor" if REAL_HARBOR else "fake-harbor"
    print(f"host contract ok ({flavor}): {freehand_harbor.__file__}")


if __name__ == "__main__":
    asyncio.run(main())
