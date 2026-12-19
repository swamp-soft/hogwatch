# Optional Windows sensor helper

Hogwatch's desktop and terminal are native Rust executables. Both work independently of this experimental helper. Use it to request CPU temperatures and package power, motherboard temperatures and fan speeds on compatible Windows x64 systems. The helper uses [LibreHardwareMonitorLib 0.9.6](https://www.nuget.org/packages/LibreHardwareMonitorLib/0.9.6) in process. It does not require the LibreHardwareMonitor desktop application.

## Local build

Build as your regular user from the repository root. Use the exact .NET 10 x64 SDK specified in [`global.json`](../../global.json). Run `dotnet --version` there to check the selected SDK. The single-file analyzer is included in the dependency lock and can change between SDK patches. When updating the SDK, regenerate and review `packages.lock.json` in the same change. The Rust binaries build independently of .NET.

### Pair F4 with a local helper

Run the following from the root of a trusted checkout in a regular PowerShell session. Keep the checkout, build directory and installed files private to your user.

```powershell
.\providers\windows\Build-Sensors.ps1
.\target\release\hogwatch-tui.exe --sensor-setup
```

The script restores the locked dependencies, publishes and self-tests the helper, writes its SHA-256 digest to `sensor-helper\hogwatch-sensors.sha256`, then builds both Rust clients with the same digest. Run either client in `target\release`. Press **F4** to see coverage. On the desktop choose **Connect helper**, review the file and select **Start helper**. You can open the same review directly with `hogwatch --sensor-setup`. In the terminal use **C**, inspect the path and press **Y**. Windows handles the approval prompt. Cancel to keep monitoring with native providers. A successful approval only requests launch; the connection status changes after the normal reader accepts an authenticated, protocol-valid reply.

Keep the adjacent `sensor-helper` directory intact. The Rust launcher requires a local fixed drive, rejects reparse points on the opened helper and directory, and compares the executable’s SHA-256 with the digest compiled into both clients before asking Windows to run it. Rebuild the pair together after a helper update; you still need to trust the build, runtime and folder. A normal Cargo build or release archive has no compiled-in digest. It can read a running helper only when that server passes the elevated same-user identity and image checks, and it shows setup guidance instead. Copying a helper next to such a build does not enable **Start helper**.

**Sidecar limitation:** the adjacent `.sha256` file is build pairing and accidental-mismatch detection for the optional PowerShell launcher, not a publisher signature or a same-user attack fix. Anyone who can write that folder can replace the helper and sidecar together. The compiled-digest F4 flow is stronger because its expected digest is inside the Rust executable, but it does not re-hash a running image or attest process memory.

### Build just the helper

```powershell
$project = 'providers/windows/Hogwatch.Sensors.csproj'
dotnet restore $project --locked-mode --source https://api.nuget.org/v3/index.json
dotnet publish $project --no-restore -c Release -o target/sensor-helper
.\target\sensor-helper\hogwatch-sensors.exe --self-test
```

### Optional PowerShell launcher

For a single launch command, run the paired build from the repository root. It publishes the helper into `target\release\sensor-helper`, writes the adjacent `hogwatch-sensors.sha256` digest, builds both Rust clients, and copies `Start-Sensors.ps1` beside them.

```powershell
.\providers\windows\Build-Sensors.ps1
.\target\release\Start-Sensors.ps1 -Room -Fullscreen
```

Run `.\target\release\Start-Sensors.ps1 -HelperOnly` for CLI readers with no desktop window. Read with `.\target\release\hogwatch-tui.exe --sensors --jsonl 1` once the helper is ready. Before elevating a helper when no same-session process has the helper name, the script requires the sidecar digest, validates its 64-hex-digit format, and compares it with the helper’s actual SHA-256 hash. A missing, malformed, or mismatched digest stops that elevation; rebuild the pair together. This is only the accidental-mismatch boundary described above, so keep the directory private and prefer the compiled-digest F4 flow.

Use `-Dashboard`, `-Sensors` or `-Room` to override the saved startup view. Windows reuses the matching Hogwatch window by default. Add `-NewWindow` for another copy. For a new window, `-Monitor secondary -Placement left` opens the left half of the largest other screen. Use `-Fullscreen` or `-Placement` individually. Press **F3** to move an open window or save default destinations.

Start the script in a normal PowerShell window after reviewing the files. The optional script skips elevation when any same-session process has the helper name, or prompts to elevate the paired helper when none does. A name match alone is not proof: the Rust client still authenticates the server before accepting telemetry, and a conflicting process can deny service. If you cancel a desktop launch, the desktop still opens with native sensors. In helper-only mode cancellation returns an error. It uses paths relative to its own location.

Keep the published files together. This framework-dependent build needs the .NET 10 x64 runtime. The optional helper and its dependencies are outside the default release archives. In particular, `LibreHardwareMonitorLib` is licensed under **MPL-2.0**; review all third-party terms (including MPL-2.0 source-availability obligations) before redistributing the helper.

### Verify the connection without hardware

The self-test checks channel filtering, serialization and a private, one-way test pipe without opening hardware. To exercise Rust payload decoding against a real helper process with simulated readings, run the following from the repository root as a regular user.

```powershell
$project = 'providers/windows/Hogwatch.Sensors.csproj'
dotnet build $project --no-restore -c Debug
cargo test --locked -p hogwatch-engine sensor_host_interop -- --ignored
```

The ignored interop test uses a private PID-scoped pipe and a clearly `cfg(test)`-only session-checked read path. It tests framing and filtering only, not production identity policy; the regular-user Debug helper is intentionally not accepted by production collectors. If your Debug output is elsewhere, set `HOGWATCH_SENSOR_INTEROP_EXE` to the helper’s full path before running the test. Production always uses the full elevated same-user token/SID, image and paired-path verifier, with separate policy and process-lifetime tests.

## Hardware session

1. Verify [PawnIO](https://pawnio.eu/) is installed and supported on the machine. This project does not install, replace or configure drivers.
2. Start `hogwatch.exe --sensors` or `hogwatch-tui.exe --sensors` as your normal user. Use `--new-window` for a second desktop window.
3. Review the helper and its dependencies. Connect from **F4** in a paired build, or launch **only** `hogwatch-sensors.exe` using **Run as administrator** under the same Windows account in the same interactive session. For a one-shot local diagnostic use `--once` in an elevated console. This prints one helper snapshot and exits.
4. Check **Sources** in the desktop view or `hogwatch-tui.exe --sensors --jsonl 1` in a regular terminal. Compare package, board and fan labels against a trusted reference under similar load. A generic fan index does not identify a physical header. Even closely related boards can have different wiring.
5. The hidden helper exits after 90 seconds without a reader. If you started it with a visible console, **Ctrl+C** stops it. Pausing or closing every dashboard can make the helper time out.

No service, automatic elevation, control settings, profiles or persisted log files are used. The library opens only its CPU and motherboard hardware groups. The helper requests temperatures, watts and RPM. It never requests a fan duty cycle or applies a fan curve. The room's optional handoff to cooling applications is a separate desktop action. Device and firmware support varies. Use one low-level monitoring application at a time if readings become intermittent.

### Optional clock and timing fields

F6 and `--hardware` can read two additional arrays from a connected helper. Earlier snapshots without these fields still work. The helper separates CPU core clock samples in MHz from bus and effective clock readings. A refresh reads the latest sample.

On AMD Family 19h Model 21h (Vermeer), the helper makes one read-only DDR4 timing snapshot at startup. It takes the hardware library’s PCI mutex with a bounded wait, checks channel state and field bounds, and returns only validated channel values. A busy mutex, unsupported CPU, unavailable PawnIO module or invalid reading leaves timings absent. These values represent active controller settings. They do not enumerate SPD or overclocking profiles. Reconnect the helper after a hardware configuration change.

## Connection status

| JSONL `helper` | Meaning |
|---|---|
| `offline` | No helper is listening. Native and WMI providers still run. |
| `connected` | The authenticated helper returned at least one channel that passed validation. This does not guarantee every sensor is available. |
| `empty` | The authenticated helper returned a valid frame with no usable channels. Check hardware support and the driver. |
| `busy` | No complete verified response arrived before the deadline. The next sample retries; another process may own the pipe. |
| `unavailable` | Access, session, server identity or connection failure. Check the Windows account, session, helper image and paired path. |
| `invalid` | The authenticated server sent a malformed, oversized or incompatible message. Rebuild both components together. |
| `not_applicable` | Linux uses its native providers. |

The independent `helper_board` field describes the helper's motherboard detection. Values are `active`, `retrying`, `no_controller`, `no_channels`, `no_values`, `read_error` and `unknown`. If startup discovers no board controller, the next uncached request retries detection once. A one-shot diagnostic does not retry. An active CPU reading can coexist with a missing board controller.

The helper sends only local, versioned JSON over a one-way named pipe. The pipe allows reads by the same Windows account and denies network access. Before accepting a snapshot, the client verifies the server session and process ID, an elevated token with the same user SID, and the `hogwatch-sensors.exe` image; paired builds also require the exact adjacent helper path. Each client makes an anonymous, read-only connection for one snapshot. Polling faster than once per second can repeat the latest helper values. The client accepts at most 128 channels and 64 KiB per snapshot, with finite, plausible temperature, RPM and power ranges. Treat all readings and names as telemetry. They never authorize process or hardware actions.

A same-session process can still create the predictable pipe name first, deny telemetry and prevent the offline precondition for guided setup. Servers that fail the session, process-lifetime, token/SID, image or paired-path checks are rejected; setup never treats a listener as proof of success. The unpaired manual flow still trusts any elevated same-user process with the `hogwatch-sensors.exe` image name because the local helper is not publisher-signed. Paired builds additionally constrain the image path and verify the compiled digest at launch, but do not re-hash the running image or attest process memory. Close a conflicting process and retry if setup reports `No verified reply`.
