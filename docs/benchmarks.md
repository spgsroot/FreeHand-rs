# Benchmark runs (Harbor)

For startup, turn latency and memory comparisons between the Python and Rust builds, see the
[migration acceptance report](rust-migration-acceptance.md).
For live model and container checks, see the [migration follow-up](rust-migration-live-follow-up.md).

The native Freehand binary runs a benchmark session without a Python runtime inside the task container. Harbor stays
the Python host: `freehand.integrations.harbor:FreehandAgent` is still the selector, and the `freehand-harbor` wheel
in `crates/freehand-harbor` supplies a minimal glue package, a pyo3 bridge that also drives the async host sequence,
the bundled prompt and the two pinned Linux CLI artifacts. The Python module only declares the `BaseAgent` subclass,
its capability and the `async def setup/run` entry points. It has no `Requires-Dist`: do not co-install the legacy
Python Freehand distribution with this wheel.

Install Harbor 0.28 in a Python 3.12 environment, then install the built wheel into that same environment. The wheel
works without any other Freehand distribution on the host.

Build the wheel from the exact release checkout and its official archive set:

```bash
FREEHAND_RELEASE_CHECKOUT=/path/to/release/checkout \
  crates/freehand-harbor/tests/build_native_cli.sh
(cd crates/freehand-harbor && maturin build --release --jobs 1 --out dist)
python3.12 -m pip install --no-deps crates/freehand-harbor/dist/freehand_harbor-*.whl
```

Building the two pinned Linux artifacts needs Docker in addition to Python 3.12, Rust 1.98 and maturin 1.16; see
[crates/freehand-harbor/README.md](../crates/freehand-harbor/README.md). `build_native_cli.sh` reads the checkout's
HEAD and uses `scripts/package-cli.sh` from that revision. Archive names, version and `SHA256SUMS-cli.txt` follow
the release contract. The standalone Rust stager (`scripts/stager.sh` in the crate)
verifies the manifest, extracts only the single safe `freehand` member from each
`freehand-<version>-<triple>.tar.gz`, checks the 64-bit little-endian ELF machine, and writes the wheel assets plus a
manifest with the source revision, version, archive SHA-256 and binary SHA-256. No Python staging script remains, and
no worktree SHA is baked into the crate.

Then run a benchmark as before:

```bash
harbor run -p tasks/<task> -a freehand.integrations.harbor:FreehandAgent -m gpt-6-astra \
  --ak reasoning_effort=high --ak api_base=http://<proxy>/v1
```

`api_base` includes `/v1`.

At runtime the extension selects the binary in this order:

1. `FREEHAND_HARBOR_BIN`
2. `FREEHAND_HARBOR_BIN_X86_64` / `FREEHAND_HARBOR_BIN_AARCH64`
3. `FREEHAND_HARBOR_BIN_DIR/freehand-linux-<arch>`
4. the wheel's `freehand_harbor_assets/bin/freehand-linux-<arch>` (SHA-checked against its manifest)
5. `<freehand package>/bin/freehand-linux-<arch>`

The Linux CLI is staged to `<session-root>/bin/freehand` and invoked as
`<cwd=session-root> <session-root>/bin/freehand benchmark <session-root>`. It reads `prompt.md`, `config.json` and
`task.md` from the session directory and writes `.state/meta.json` with `input_tokens`, `cached_tokens`,
`output_tokens`, `cost_usd` and the keys Harbor records. No Python is required inside the task container.

The adapter fixes a few settings so that runs are comparable with each other:

- one JSON response per request (no streaming) and no `prompt_cache_key`;
- the API key from the environment (`auth=api_key`), never a ChatGPT sign-in;
- flat prices for the cost in the model's status line ($10 / $1 / $50 per million input / cached input / output
  tokens), whatever the built-in price table says.

A benchmark session has no context window recorded, so the status line shows the context size without `/ <window>`.
The host contract can use the released Harbor package with a fake environment. It does not call a real model API,
publish a wheel, or start a container.
