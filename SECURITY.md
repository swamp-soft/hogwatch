# Security Policy

## Supported Versions

Security fixes are maintained on `main` and the current `0.3.x` release line.

## Trust Boundaries

Hogwatch is a local system monitor designed with explicit platform and privilege boundaries:

- **Read-only on Linux and macOS:** Process monitoring on Linux and macOS never opens termination handles or sends signals.
- **PID-reuse-verified termination on Windows:** Every termination action requires explicit user confirmation. Targets are keyed by `(pid, create_time)` and verified via `GetProcessTimes` on the open process handle immediately before calling `TerminateProcess`. Core OS and launcher image names (`svchost.exe`, `csrss.exe`, `explorer.exe`, etc.) are only shielded when their executable paths verify inside trusted non-writable Windows system roots. Unknown paths fail closed and emit a warning for protected names; genuine kernel pseudo-processes without executable paths remain shielded.
- **Optional Windows sensor helper (`providers/windows/`):** Built separately and omitted from default release archives. When used, the elevated helper exposes read-only telemetry over a local same-account named pipe, denies network access, and accepts no control commands. The client verifies the server session and process ID, an elevated token with the same user SID, and the `hogwatch-sensors.exe` image, and revalidates process lifetime around the payload read; paired builds also require the exact adjacent path and verify its compiled digest at launch. Servers that fail these checks are rejected. Setup reports only that launch was requested; the normal reader must accept an authenticated, valid frame before reporting a connection. A same-session squatter can still occupy the predictable pipe name and deny telemetry. The unpaired manual flow trusts any elevated same-user process with the helper image name because the local helper is not publisher-signed. Paired builds do not re-hash a running image or attest process memory.
- **Manual launcher sidecar:** `Build-Sensors.ps1` writes a helper SHA-256 sidecar for `Start-Sensors.ps1`. This detects accidental build mismatches only: anyone who can write the folder can replace the helper and sidecar together. It is neither a publisher signature nor a same-user attack defense. The F4 flow's compiled digest is stronger, subject to the runtime-attestation limitation above.
- **Telemetry and JSONL privacy:** `--agents` omits process names, command lines, and paths, though it still reveals PIDs and resource activity. Full `--jsonl` traces, `--hardware` snapshots, queue listings, and screenshots can identify local devices or projects; treat raw captures as private.
- **Network traffic:** Hogwatch sends no telemetry and makes no outbound network requests except opt-in latency probes when the I/O view (**F8**), Latency tile, or `--io --jsonl` (without `--no-probes`) is active.

## Reporting a Vulnerability

Please report security issues privately through GitHub Security Advisories:

https://github.com/swamp-soft/hogwatch/security/advisories/new

Do not open a public issue for an unpatched vulnerability. Before attaching logs, captures, or reproduction data, scrub any local paths, hostnames, usernames, command lines, or private system details.
