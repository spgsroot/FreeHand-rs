## What this changes

<!-- One change per pull request. Link the issue it was discussed in. -->

## How it was tested

<!-- The test you added or changed, and anything you checked by hand. -->

## Checklist

- [ ] `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  and `cargo test --workspace --locked` pass
- [ ] A line under "Unreleased" in `CHANGELOG.md`
- [ ] No change to what the model sees (prompt, tool descriptions, status line, notes), or benchmark evidence is attached
- [ ] The benchmark CLI still runs in a Linux task container without Python
