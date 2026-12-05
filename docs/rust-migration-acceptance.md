---
node_type: report
status: frozen
updated: 2026-12-05
---

# Python-to-Rust migration acceptance

These measurements compare the Python parent [`024c3fa`][python] with the first public Rust port [`9829ba6`][rust].
They measure local harness work with a loopback provider, not model speed. Both builds identify as `0.1.2`.
The [raw samples and summaries](rust-migration-measurements.json) include CPU time, memory, and browser counters.

## Performance and memory

Values are medians. CLI and API rows have 20 measured pairs, Chrome has 7, and desktop has 5. Each workload used
one warm-up pair and alternated which implementation ran first. For the small Chrome and desktop samples, the
nearest-rank p95 in the data file is the maximum observed value, not a reliable estimate of a production tail.

| Workload / metric | Python / Electron | Rust / Tauri | Rust change |
| --- | ---: | ---: | ---: |
| CLI `--version`, wall time | 110.74 ms | 17.13 ms | −84.5% |
| Headless Bash round trip, wall time | 708.25 ms | 313.97 ms | −55.7% |
| Headless Bash round trip, CPU time | 375.68 ms | 118.81 ms | −68.4% |
| Headless process, peak RSS | 53.34 MiB | 22.12 MiB | −58.5% |
| Web API server startup | 346.35 ms | 16.63 ms | −95.2% |
| Web API message to idle after Bash | 853.42 ms | 877.39 ms | +2.8% |
| Chrome Enter to first rendered reply | 931.77 ms | 597.94 ms | −35.8% |
| Chrome Enter to idle | 992.64 ms | 997.53 ms | +0.5% |
| Web server during Chrome turn, peak RSS | 52.72 MiB | 25.05 MiB | −52.5% |
| Chrome process tree, sampled peak RSS | 902.84 MiB | 949.86 MiB | +5.2% |
| Desktop smoke launch through exit | 1994.74 ms | 1506.53 ms | −24.5% |
| Desktop shell process, sampled peak RSS | 202.36 MiB | 129.11 MiB | −36.2% |
| Desktop web daemon, sampled peak RSS | 45.95 MiB | 18.27 MiB | −60.2% |

The host was an Apple M1 Pro with 10 cores, 16 GiB RAM and macOS 27.2.1, with other work running. Rust used a
Cargo release build with rustc 1.98.1. Python was 3.12.14, Chrome 158.0.8127.108, Electron 45.3.4 and Tauri 2.13.0.
Each repetition started a fresh process, profile and working directory. Chrome used a fresh headless browser profile.

- **CLI and web API:** scripted Responses provider returns a Bash `echo hi`, then checks that its output reached
  the second model request. The API driver listens for a completed turn and `idle` before shutdown.
- **Chrome:** same browser for both builds, one scripted Markdown reply, real input and Enter. `wait4` records
  the web server's peak resident memory; `ps` samples Chrome's descendant tree at 50 ms intervals. Summing RSS
  may count shared pages more than once. The result does not isolate a WebAssembly allocation or reflect machine-wide
  memory. The API and Chrome runs have different reply and completion checks; compare within each row.
- **Desktop:** the built-in smoke mode loads the real page, verifies readiness and a working bridge, and exits.
  The samples separate the shell process from the daemon. The shell's descendant tree is not a comparable total:
  the daemon can detach and WebKit can run renderer services outside the Tauri process tree. No desktop turn was timed.

## Reproduce the offline measurements

From the Rust checkout, prepare the pinned Python source and development dependencies alongside it:

```sh
export FREEHAND_BENCH_LEGACY="$(pwd)/../freehand-python-baseline"
git worktree add --detach "$FREEHAND_BENCH_LEGACY" 024c3fa41d5a5ea46b91c17c9b777a5a645e5fc0
(cd "$FREEHAND_BENCH_LEGACY" && uv sync --locked --extra dev --python 3.12)
py="$FREEHAND_BENCH_LEGACY/.venv/bin/python"
rust_src="$(pwd)/../freehand-rust-baseline"
git worktree add --detach "$rust_src" 9829ba65c63d4e30db5ef9980ca4232d329feebd
(cd "$rust_src" && cargo build --release --locked --bin freehand)
rust_bin="$rust_src/target/release/freehand"
"$py" docs/migration-bench/cli-web.py "$rust_bin" --samples 20
"$py" docs/migration-bench/chrome.py "$rust_bin" --samples 7 --warmup 1
```

Both drivers use the Python checkout's fixture server. The CLI driver invokes the legacy entry point with
`-m freehand`. Set `FREEHAND_CHROME` if Chrome is not in the default location.

For desktop, use a logged-in macOS GUI session. Build the Tauri binary and install the baseline's Electron
runtime. The legacy desktop app must point at the baseline `freehand` entry point installed by `uv sync`.

```sh
(cd "$rust_src" && cargo build --release --locked --manifest-path crates/freehand-desktop/Cargo.toml)
legacy_app="$FREEHAND_BENCH_LEGACY/desktop"
(cd "$legacy_app" && npm ci)
electron="$legacy_app/node_modules/electron/dist/Electron.app/Contents/MacOS/Electron"
"$py" docs/migration-bench/desktop.py \
  "$rust_src/crates/freehand-desktop/target/release/freehand-desktop" "$rust_bin" \
  "$electron" "$legacy_app" "$FREEHAND_BENCH_LEGACY/.venv/bin/freehand" --samples 5 --warmup 1
```

The drivers print JSON records followed by a summary. For system and `wait4` RSS, the drivers assume macOS units.
These measurements do not check sustained loads, concurrency, Linux process memory or model throughput.

## Practical acceptance with live models

Both implementations used Chat Completions through the same authenticated gateway. For each run, a new profile
and workspace held synthetic data. A `pre_bash` hook allowed only the exact fixture command, and the shell did not
inherit the API credential. `--json` was checked for the tool start, tool end, completed reply and matching file
contents. [Sanitized results](rust-migration-live-results.json) omit endpoint details, request bodies and credentials.

| Scenario | Python baseline | Rust with CA-bundle fix |
| --- | --- | --- |
| Headless Bash and streaming: two DeepSeek V4.1 Flash routes, GLM-5.3 | Pass (3/3) | Pass (3/3) |
| Qwen 3.8 Flash Next | HTTP 504 before the tool call | HTTP 504 before the tool call |
| PTY: file write, rendered answer and `/quit` | Pass with typed prompt | Pass with positional prompt |
| Chrome: typed prompt, rendered answer, file write, reload same session | Pass | Pass |
| MCP: model calls a tool on a loopback HTTP JSON-RPC server through Bash | Pass | Pass |
| Continue, fork, list, export, trace | Pass; fork changed parent transcript bytes | Pass; parent unchanged |
| Reopen the same session in the other build | Pass; one session, trace verified | Pass; one session, trace verified |
| Authenticated model catalog | All four requested models listed | All four requested models listed |

The Python PTY run with a positional first message did not complete; the typed-prompt run did.

The original Rust build failed all four inference probes before sending HTTP. A TLS client diagnostic identified
missing trust roots; loading the same PEM bundle used by Python fixed the handshake without disabling verification.
The offline regression confirmed that a malformed `SSL_CERT_FILE` stops a native request before credentials are sent.
After the fix, three models returned tool results end to end; the fourth returned HTTP 504 in both builds.

The live runs use synthetic tasks, not a coding-quality benchmark. Desktop window and bridge startup were exercised
in native smoke mode; no live model turn ran inside either desktop shell. The Harbor 0.28.0 host contract passed
with the compiled adapter and a simulated task container. A real container and the wheel asset-installation cases
were blocked by unavailable Docker and unstaged Linux release binaries. No real ChatGPT sign-in, Anthropic Messages
or Copilot account, native hardware drag-and-drop, or signed installer/update was exercised.

[python]: https://github.com/microsoft/FreeHand/tree/024c3fa41d5a5ea46b91c17c9b777a5a645e5fc0
[rust]: https://github.com/spgsroot/FreeHand-rs/tree/9829ba65c63d4e30db5ef9980ca4232d329feebd
