# freehand-harbor

The Rust CPython extension behind `freehand.integrations.harbor:FreehandAgent`. Harbor stays the
Python host; this crate owns the benchmark policy, the async host sequence, the installable selector
module, the Linux CLI artifacts and the in-container contract.

## Installable layout

The wheel installs:

| Wheel path | Purpose |
| --- | --- |
| `freehand_harbor/_native.abi3.so` | pyo3 `AgentCore` plus the native setup/run awaitables |
| `freehand/__init__.py`, `freehand/integrations/__init__.py` | minimal host package; no Python Freehand runtime |
| `freehand/integrations/harbor.py` | minimal `FreehandAgent(BaseAgent)` subclass and two `async def` declarations |
| `freehand_harbor_assets/bin/freehand-linux-x86_64` | pinned Linux x86_64 CLI |
| `freehand_harbor_assets/bin/freehand-linux-aarch64` | pinned Linux aarch64 CLI |
| `freehand_harbor_assets/manifest.json` | release revision, version, archive and binary SHA-256 |
| `freehand_harbor_assets/prompt.md` | bundled system prompt; no Python package dependency |

The wheel is the whole Freehand side: it has no `Requires-Dist` and installs the minimal
`freehand` glue package itself. Do not install or co-install `freehand-ai` with this wheel; a fresh
Harbor environment contains only these glue modules, the native extension, the bundled prompt and
the two Linux CLI artifacts.

## Async host flow

Harbor awaits Python coroutines, so `FreehandAgent.setup` and `FreehandAgent.run` are the only
Python coroutines in the adapter and each one awaits the native object returned by
`AgentCore.setup`/`AgentCore.run`. Those objects implement the coroutine protocol in Rust and drive
the whole host sequence: the setup probes, uploads, install and benchmark commands, the 60-second
`.state/meta.json` poll, its cancellation, the staged-file cleanup, AgentContext accounting, and the
harness download into `logs_dir/harness`. The Python module keeps only the Harbor imports, the
capability declaration and the `BaseAgent` subclass.

Build one installable wheel from the official release archive set:

```bash
FREEHAND_RELEASE_CHECKOUT=/path/to/integration/checkout \
    crates/freehand-harbor/tests/build_native_cli.sh
(cd crates/freehand-harbor && maturin build --release --jobs 1)
python3.12 -m pip install --no-deps dist/freehand_harbor-*.whl
```

The stager is a standalone Rust binary (`stager/`, invoked through `scripts/stager.sh`); no Python
staging script remains.

`maturin develop` is the development build; `tests/install_contract.sh --develop` installs the
extension, stages the assets and copies the selector overlay onto the installed `freehand` package,
then runs the same synthetic host proof.

## Pinned Linux CLI artifacts

`native.json` pins the release version, target triples and archive template:

| Arch | Rust target | Artifact |
| --- | --- | --- |
| x86_64 | `x86_64-unknown-linux-gnu` | `freehand-linux-x86_64` |
| aarch64 | `aarch64-unknown-linux-gnu` | `freehand-linux-aarch64` |

The release checkout contract is the native release worker's `scripts/package-cli.sh`:
`freehand-<version>-<triple>.tar.gz` containing `freehand` and `LICENSE`, beside
`SHA256SUMS-cli.txt`; the version comes from the release checkout's workspace `Cargo.toml`.
`freehand-harbor-stage` requires the exact `--source-revision` (40-hex SHA), optionally verifies it
against `--source-checkout`, verifies every archive against the checksum manifest, extracts only the
single safe `freehand` member, checks the 64-bit little-endian ELF machine, and records the actual
revision, version, archive SHA-256 and binary SHA-256 in `manifest.json`. No worker-tree SHA is
baked into the crate. At runtime, when packaged assets are selected, the extension verifies the
binary SHA-256 against `manifest.json` before staging.

The runtime selects, in order:

1. `FREEHAND_HARBOR_BIN`
2. `FREEHAND_HARBOR_BIN_X86_64` / `FREEHAND_HARBOR_BIN_AARCH64`
3. `FREEHAND_HARBOR_BIN_DIR/freehand-linux-<arch>`
4. the wheel's `freehand_harbor_assets/bin/freehand-linux-<arch>` (SHA-checked)
5. `<freehand package>/bin/freehand-linux-<arch>`

## Container contract

The Linux CLI is staged to `<session-root>/bin/freehand` and invoked as:

```text
<cwd=session-root> <session-root>/bin/freehand benchmark <session-root>
env: FREEHAND_SESSION=<session-root>
```

It reads `prompt.md`, `config.json` and `task.md` from the session directory and writes
`.state/meta.json` with `input_tokens`, `cached_tokens`, `output_tokens`, `cost_usd` (plus any
keys Harbor should record). No Python is required inside the task container.

## Build and tests

```bash
(cd crates/freehand-harbor && cargo test --locked --lib)
(cd crates/freehand-harbor && cargo clippy --locked --all-targets -- -D warnings)
crates/freehand-harbor/tests/run_host_contract.sh
crates/freehand-harbor/tests/install_contract.sh
FREEHAND_HARBOR_REAL_PYTHON=/path/to/harbor-venv/bin/python \
    crates/freehand-harbor/tests/real_harbor_contract.sh
crates/freehand-harbor/tests/build_native_cli.sh   # Docker build of both pinned artifacts
crates/freehand-harbor/tests/native_container.sh both
```

`run_host_contract.sh` builds the extension into a temporary `freehand_harbor` package and runs the
real selector against fake Harbor modules and a fake container on a temporary directory. The same
host contract covers stage and install failures, exact host exception types, run cancellation,
the meta poller stopping with the run, and the harness download.
`install_contract.sh` additionally proves the wheel/dev install, the selector overlay, the staged
assets and the manifest without a `freehand-ai` distribution.
`real_harbor_contract.sh` runs the same host proof against the released Harbor 0.28 `BaseAgent`,
`BaseEnvironment` and `AgentContext`; pass `FREEHAND_HARBOR_REAL_PYTHON` for an interpreter that
already has Harbor installed. `native_container.sh` runs the real pinned Linux CLI inside
`python:3.13-slim-trixie` against a scripted local HTTP provider; it uses no model credentials and
no external traffic. Set `FREEHAND_HARBOR_PYTHON` or `MATURIN` to override the interpreters/tool.

Minimum build requirements: Python 3.12+, Rust 1.98 (edition 2024) and maturin 1.16; Docker is
needed only to build the two Linux CLI artifacts and run the container proof. Minimum runtime:
Python 3.12+, Harbor 0.28, a Linux task container (x86_64 or aarch64) and no Python inside it.
