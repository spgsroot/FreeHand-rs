# GitHub Copilot (experimental)

Freehand can use a GitHub Copilot subscription through the **official standalone Copilot CLI runtime**. Freehand does
not imitate an IDE, copy another application's OAuth client ID, read a Copilot token, or call undocumented Copilot
inference endpoints directly. The runtime owns sign-in, its credential store and managed policy; Freehand drives it
over the official Content-Length-framed JSON-RPC 2.0 protocol (protocol version 4, as spoken by the pinned SDK
2.0.6).

## Install the runtime and sign in

Install the official GitHub Copilot runtime separately. Freehand finds it in this order:

1. `COPILOT_CLI_PATH` (an executable or a bundle directory),
2. `FREEHAND_COPILOT_RUNTIME`,
3. `COPILOT_CLI_EXTRACT_DIR`,
4. the SDK-style cache under `~/Library/Caches/copilot-sdk` (macOS) or `$XDG_CACHE_HOME/copilot-sdk` (Linux).

A runtime directory may contain `copilot-runtime` or `copilot` directly, or under `prebuilds/<os>-<arch>/`. If no
runtime is found, sign-in, model listing and a Copilot turn fail with:

```text
Install the official GitHub Copilot runtime and set COPILOT_CLI_PATH; see docs/copilot.md.
```

Then run:

```bash
freehand login copilot              # device flow; prints the URL and code
freehand login copilot --default    # make it the provider of new sessions
freehand login copilot --no-browser # print the URL without opening it
```

The first run starts the runtime (which may download it). Complete the GitHub device flow in the browser. The runtime
stores its credentials under `$FREEHAND_HOME` (`COPILOT_HOME` for the child) in its own credential store; Freehand
keeps only `copilot-status.json` with the display login and authenticated flag. `freehand status` reports
`GitHub Copilot: configured (official runtime verifies credentials when used).`

```bash
freehand models --provider copilot
freehand --provider copilot
freehand check --provider copilot   # live tiny agent turn; consumes Copilot usage
freehand logout copilot             # removes the runtime-managed sign-in
```

`--provider copilot`, or `--default` at login, applies to new conversations. `/model` switches an existing
conversation. The default model is the runtime's `auto` unless `--model`, the connection, or a per-model override
names another one; `freehand models --provider copilot` lists what the runtime offers. In the browser or desktop
interface, open **Models → Add connection → GitHub Copilot**; the process serving that interface must be able to
find the runtime. `freehand logout copilot` removes the runtime-managed sign-in and warns when another source
(`COPILOT_GITHUB_TOKEN`, `GH_TOKEN` or `gh auth`) still authenticates.

## Health and failure behaviour

- **Missing runtime:** the install message above, with no fallback to another provider.
- **Not signed in:** run `freehand login copilot`; `freehand status` shows whether a runtime is configured, while the
  runtime verifies the actual credential when used.
- **Managed settings or unresolved policy:** the turn is refused. Freehand cannot enforce an organization's Copilot
  managed policy through its own tool loop, so it fails closed and releases no tool calls.
- **Stopped or crashed runtime:** the turn fails with an installation/health message; the session keeps its
  transcript.
- **`freehand check --provider copilot`:** an explicit live check through the same native turn loop. It consumes
  Copilot usage and is not part of the offline test suite.

The runtime is started with `--headless --no-auto-update --stdio`, `COPILOT_HOME` set to the profile, and keychain
integration disabled. Freehand removes Copilot BYOK/proxy overrides (`COPILOT_PROVIDER*`,
`GITHUB_COPILOT_API_TOKEN`, `COPILOT_API_URL`) from the child rather than letting them silently change the connection.

## What runs where

Freehand remains responsible for bash execution, the transcript, and advancing to the next model call. For each call:

1. The adapter creates a disposable runtime session with Freehand's system prompt and declaration-only tools.
2. It imports the current transcript, including edits and previous tool results, without executing imported tools.
3. It requests one model turn. Tools are declaration-only: there are no runtime tool handlers or permission
   approvals.
4. It returns the response and tool calls to Freehand, then aborts and deletes the temporary session.

The runtime's own tool discovery, repository hooks/instructions, memory, skills, automatic compaction and autonomous
continuations are disabled. Streaming text, reasoning summaries, usage, cancellation and inline images are supported;
images must be inline data URLs, not remote URLs or paths. The adapter preserves visible conversation and tool
history, not provider-private opaque reasoning state.

Copilot uses the official API endpoint and authentication. Custom `api_base`, alternative `auth` modes,
`request_extra`, `max_output_tokens` and gateways are refused rather than silently ignored. Subscription allowances,
AI Credits, budgets, model permissions and organization policies still apply. Subscription access is **not unlimited
free API access**, and Freehand's local cost estimates are not your Copilot bill.

Managed-policy handling remains enabled. Freehand refuses connections with organization/device-managed settings or
unresolved policy instead of bypassing required approvals or sandboxing.

## Verification

The offline tests use a local JSON-RPC fixture and do not call Copilot, download a runtime or need credentials:

```bash
cargo test --test copilot_native --locked
cargo test --test cli_auth --locked
```

They cover a tool continuation, cancellation, policy refusal, sign-in/logout, model listing and the
missing-runtime diagnostics. A real sign-in and a subscription-backed model call are explicit live checks only:
`freehand login copilot`, then `freehand check --provider copilot`. Those consume Copilot usage and are not run by
CI.

Official references: [Copilot CLI](https://github.com/github/copilot-cli),
[SDK](https://github.com/github/copilot-sdk),
[OAuth setup](https://docs.github.com/en/copilot/how-tos/copilot-sdk/setup/github-oauth),
[pricing](https://docs.github.com/en/copilot/reference/copilot-billing/models-and-pricing).
