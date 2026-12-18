## Summary

<!-- Briefly describe what changed and why. -->

## Verification

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --locked --workspace --all-targets -- -D warnings`
- [ ] `cargo test --locked --workspace`
- [ ] `python3 packaging/check_docs.py` (or `py -3 packaging/check_docs.py` on Windows)
- [ ] UI / theme changes visually checked with `--qa-shot` / `--tui-shot` (and temporary captures removed)

## Safety & Privacy Checklist

- [ ] No personal names, emails, hostnames, local paths, or unredacted captures added
- [ ] Every new `unsafe` block has a `// SAFETY:` proof (and `hogwatch-core` remains `#![forbid(unsafe_code)]`)
- [ ] Termination confirmations, `(pid, create_time)` verification, and OS-process shielding remain intact
- [ ] If touching shared Swampsoft files (`engine/src/theme/suite.rs`, `app/src/ui/chrome.rs`, `themes/`, `packaging/suite.py`), kept free of app-specific strings and noted for Pirogue sync
