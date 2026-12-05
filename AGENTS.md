# Rules for coding agents in this repository

Freehand itself loads this file into the first message of a session started here. Other agents that read `AGENTS.md`
do the same.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
FREEHAND_REQUIRE_BROWSER=1 cargo test --locked --test web_native_browser --test web_native_workbench
sh scripts/web-wasm.sh --check  # verify checked-in browser assets
```

## Layout

- `src/runtime/`: the agent loop, providers, and benchmark entry point.
- `src/main.rs`, `src/cli_*.rs`, and `src/tui/`: the command line and interactive terminal.
- `src/web/` and `crates/freehand-web/`: the loopback browser service and Rust/WebAssembly interface.
- `crates/freehand-desktop/`: the Tauri shell around the loopback service; no agent code.
- `crates/freehand-harbor/`: the Rust benchmark adapter and its Python host entry point.
- `src/mcp/`: the client behind `freehand mcp`. Servers are reached from bash; they are never turned
  into tools of the model.
- `src/freehand/prompt.md`: the system prompt.
- `tests/`: offline tests using local scripted providers, a pseudo-terminal, and Chrome.

## Rules

- What the model sees (`prompt.md`, the tool descriptions in `tool_specs`, the status line, harness notes, the
  first message's context block in `session.context_block`) is not changed as part of another task. Ask first.
- Do not add a feature that decides something for the model: no plan mode, todo tool, sub-agent tool, automatic
  compaction or approval prompt.
- A change in behaviour comes with a test. Never call a real model API from a test.
- Keep the root Cargo workspace version, desktop Cargo and Tauri versions, and Harbor Cargo and wheel versions
  in sync.
- Add a line under "Unreleased" in `CHANGELOG.md` for anything a user would notice.
- Lines are at most 120 characters. Comments say why, not what.
- Never write credentials, tokens or the contents of `~/.freehand/auth.json` to a log, transcript or test fixture.
- After implementing a feature and verifying that its tests pass, commit your changes for that feature.
- Commit only your own changes; leave unrelated or pre-existing changes untouched unless explicitly asked to
  include them.
- Do not push or tag unless asked.
