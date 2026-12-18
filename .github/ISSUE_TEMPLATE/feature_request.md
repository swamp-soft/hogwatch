---
name: Feature request
about: Suggest an improvement or new capability
title: "[Feature]: "
labels: enhancement
assignees: ""
---

## Problem or use case

Describe what you are trying to observe or solve and why current views or CLI flags do not cover it.

## Proposed behavior

Describe how you would expect the desktop GUI, terminal UI, or CLI output to behave.

## Platform scope

- [ ] Windows x64
- [ ] Linux x86-64
- [ ] macOS (Apple Silicon / Intel)

## Alignment with project scope

Hogwatch keeps binaries native, lightweight, and dependency-minimal (no async runtimes like `tokio`, no TUI frameworks like `ratatui`/`crossterm`, no Arrow/Parquet crates, and no weakening of termination safety or read-only guarantees). Note any trade-offs or privacy considerations.
