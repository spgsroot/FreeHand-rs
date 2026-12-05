---
node_type: report
description: >-
  Paired live checks with DeepSeek V4.1 Flash compare Python and Rust transports, context compaction,
  browser controls, and benchmark staging.
status: frozen
updated: 2026-12-05
---

# Expanded live-model acceptance

The [performance and memory report](rust-migration-acceptance.md) uses a loopback provider. This second pass
compares the Python baseline [`024c3fa`][python] with the merged Rust implementation [`096927f`][rust] through
an authenticated gateway. [Sanitized results](rust-migration-live-results.json) retain the checks and outcomes,
not the endpoint, credentials, or request bodies.

## Paired results

Each case used DeepSeek V4.1 Flash, a fresh profile and workspace, and synthetic input. Shell access was limited
to the fixture commands; the tool environments did not inherit the API credential. Python and Rust both passed:

| Scenario | What the run verified |
| --- | --- |
| Responses over HTTPS | Bash wrote the exact file; the final reply contained its contents. |
| Nonstreaming Chat Completions | Same file and reply checks with streaming disabled. |
| Staged benchmark runtime | Both runtimes produced the exact file, reply, journal and usage. |
| Context compaction | Both emitted a completed compaction event, wrote an archive and recalled the test identifier. |
| Chrome attachment and suggestion | File text reached the model; Tab accepted the suggested draft without sending. |
| Chrome queue and cancel | Take-back restored the draft; the cancelled tool did not write its completion marker. |
| Chrome changes and undo | The model wrote the expected file; `/diff` and the undo confirmation removed it. |
| Chrome Responses with steering enabled | The turn wrote the expected file and produced a visible reply and trace. |

The macOS Rust desktop window also completed a live DeepSeek turn. It wrote the exact file and saved the expected
assistant reply. The isolated Python/Electron run did not reach an actionable composer after its daemon startup
timeout, so this is not a paired desktop turn. The earlier offline launch-and-bridge smoke passed for both shells.

## What the gateway did not verify

The WebSocket upgrade returned HTTP 405. The browser turn with steering enabled completed, but neither browser
showed a transport-switch notice. That run does not establish a WebSocket connection, live mid-turn steering or
fallback UX. The offline Rust tests `a_refused_upgrade_is_classified_for_the_http_fallback` and
`a_steer_after_a_websocket_fallback_waits_for_its_own_turn` cover the refused-upgrade and queued-steering contracts.

Qwen 3.8 Flash Next failed before Bash on both implementations in the original runs (HTTP 504). In the repeat,
Python received HTTP 400 and Rust received HTTP 504. No Qwen end-to-end pass or cause for the different status
codes was established.

The staged runtime check is not a full Harbor container trial. Production ChatGPT sign-in, Anthropic Messages
and Copilot accounts, signed installers and updates were not tested with live credentials or distribution builds.

[python]: https://github.com/microsoft/FreeHand/tree/024c3fa41d5a5ea46b91c17c9b777a5a645e5fc0
[rust]: https://github.com/spgsroot/FreeHand-rs/tree/096927f6de697f5f0e622ad8d008871924bf4301
