---
node_type: report
description: >-
  Extends Python-to-Rust parity checks with Linux containers, the installed Harbor wheel,
  a live Electron turn, and gateway transport probes.
status: frozen
updated: 2026-12-05
---

# Live migration acceptance: desktop, containers, and transports

The Python baseline is [`024c3fa`][python]. The Rust CLI and Linux packages were built from [`4e339f7`][rust],
which passed [CI][ci] on macOS and Ubuntu. This report extends the earlier [live results][live]; the separate
[performance and memory report][bench] still describes its original pinned builds. See the [sanitized results][json]
for the individual outcomes.

## New evidence

| Scenario | Python baseline | Rust |
| --- | --- | --- |
| DeepSeek desktop turn | Electron: exact file and visible reply | Tauri passed in the earlier [live run][live] |
| DeepSeek benchmark in a Linux arm64 container | Pass | Pass |
| Responses over the browser WebSocket relay | Selected HTTP; no WebSocket pass | Pass without fallback |

The desktop fixture used a fresh Electron profile and a temporary project. Input went through the rendered
composer, not a direct API call. The container runs used the legacy `src/run.sh` and `freehand benchmark`, with
synthetic files, a Bash command allowlist, and a loopback relay. Only the relay held the live credential. The relay
forwarded nonstreaming Responses to the gateway. Both runtimes made two model calls, wrote the exact file,
returned its contents, and recorded usage and a journal. Python needed a writable trace directory beside the
session; the container root remained read-only.

The Rust browser client made two WebSocket upgrades and received two completed Responses from DeepSeek. Bash
wrote the exact file and the window displayed its contents. The relay used HTTPS SSE upstream and did not
implement mid-turn steering. A later paired run verified browser steering with live DeepSeek through a loopback
WebSocket relay. See `browser_mid_turn_steering` in the [sanitized results][json].

## Harbor package and container checks

The two Linux CLI packages passed the release checksum check. The installed wheel's manifest and both ELF binary
hashes matched the staged assets. `tests/real_harbor_contract.sh` passed with Harbor 0.28.0 and the installed wheel;
that contract uses a simulated task environment. The separate `tests/native_container.sh both` check ran the staged
CLIs in real arm64 and x86-64 OCI containers with a local fixture provider. The live arm64 runs above exercised the
benchmark runtimes directly, not the full `harbor run` orchestration path.

## Remaining limits

- **Qwen 3.8 Flash Next:** a direct text-only Chat Completions request returned HTTP 200 and the expected text.
  Neither harness completed the streaming Bash or nonstreaming text-prompt case. A separate minimal request with
  one declared function timed out without streaming and returned HTTP 504 with streaming. The plain-text pass
  does not establish tool support or end-to-end harness parity.
- **Direct WebSocket:** the authenticated upgrade returned HTTP 405. The later relay test did not verify direct
  gateway steering.
- **Anthropic Messages:** the gateway returned HTTP 401 to the Messages probe and listed no Claude-named route
  among its 19 models. No separate Anthropic credential was available for a direct provider run.
- Production ChatGPT and Copilot sign-in, physical desktop drag-and-drop, signed installers and updates, and full
  live `harbor run` orchestration remain unverified. No distribution artifacts were published in this pass.

[python]: https://github.com/microsoft/FreeHand/tree/024c3fa41d5a5ea46b91c17c9b777a5a645e5fc0
[rust]: https://github.com/spgsroot/FreeHand-rs/tree/4e339f79661492b5f84a6e5fe9a75ac244a62201
[ci]: https://github.com/spgsroot/FreeHand-rs/actions/runs/47516943009
[live]: rust-migration-live-acceptance.md
[bench]: rust-migration-acceptance.md
[json]: rust-migration-live-results.json
