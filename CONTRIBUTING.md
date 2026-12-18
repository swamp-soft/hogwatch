# Contributing to Hogwatch

Thank you for your interest in contributing to Hogwatch (part of the Swampsoft tool suite).

## Getting Started

Read [AGENTS.md](AGENTS.md) before making changes. It documents the repository layout, crate boundaries, hard engineering invariants (including `#![forbid(unsafe_code)]` in `hogwatch-core`, `// SAFETY:` proofs, PID-reuse verification, and TUI cell hygiene), and extension recipes.

Please review and follow our [Code of Conduct](CODE_OF_CONDUCT.md).

## Verification Before Opening a PR

Run the workspace checks locally before submitting a pull request:

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
python3 packaging/check_docs.py
```

On Windows PowerShell, use `py -3 packaging/check_docs.py`. See [AGENTS.md](AGENTS.md) for visual verification commands (`--qa-shot` and `--tui-shot`) when changing UI layouts or themes.

## Privacy Hygiene

Never commit personal names, email addresses, hostnames, real local file paths, conversation IDs, or unredacted telemetry captures in code, tests, docs, or screenshots. Store temporary visual review captures under ignored `target/`.

## Shared Swampsoft Files

Hogwatch shares several modules with its sibling terminal application Pirogue:

- `engine/src/theme/suite.rs`
- `app/src/ui/chrome.rs`
- `themes/README.md` and `themes/template.ini`
- `packaging/suite.py`

Keep these files free of app-specific strings or policies, and note any changes to them in your pull request so they can be synced cleanly across both repositories.

## Licensing

Hogwatch is dual-licensed under the [MIT License](LICENSE-MIT) or the [Apache License, Version 2.0](LICENSE-APACHE), at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Hogwatch is dual-licensed under the same terms, without any additional terms or conditions.
