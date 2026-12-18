# Security Policy

## Supported Versions

Security fixes are maintained on `main` and the current `0.3.x` release line.

## Trust Boundaries

Hogwatch is a local system monitor designed with explicit platform and privilege boundaries:

- **Read-only on Linux and macOS:** Process monitoring on Linux and macOS never opens termination handles or sends signals.
- **PID-reuse-verified termination on Windows:** Every termination action requires explicit user confirmation. Targets are keyed by `(pid, create_time)` and verified via `GetProcessTimes` on the open process handle immediately before calling `TerminateProcess`. Core OS and launcher image names (`svchost.exe`, `csrss.exe`, `explorer.exe`, etc.) are only shielded when verified inside trusted non-writable Windows system roots.
- **Optional Windows sensor helper (`providers/windows/`):** Built separately and omitted from default release archives. When used, the elevated helper exposes read-only telemetry over a local same-account named pipe, denies network access, and accepts no control commands.
- **Telemetry and JSONL privacy:** `--agents` omits process names, command lines, and paths, though it still reveals PIDs and resource activity. Full `--jsonl` traces, `--hardware` snapshots, queue listings, and screenshots can identify local devices or projects; treat raw captures as private.
- **Network traffic:** Hogwatch sends no telemetry and makes no outbound network requests except opt-in latency probes when the I/O view (**F8**), Latency tile, or `--io --jsonl` (without `--no-probes`) is active.

## Reporting a Vulnerability

Please report security issues privately through GitHub Security Advisories:

https://github.com/swamp-soft/hogwatch/security/advisories/new

Do not open a public issue for an unpatched vulnerability. Before attaching logs, captures, or reproduction data, scrub any local paths, hostnames, usernames, command lines, or private system details.
